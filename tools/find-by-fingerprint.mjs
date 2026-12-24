// One-off, read-only: look for other copies of lost Discord uploads.
// Usage: node find-by-fingerprint.mjs <backup folder> <recovered folder> <new output folder> <tag>=<days before>,<days after>...
// Searches one server, the one in FP_GUILD, only around each tag's upload date.
// Needs the npm package `thumbhash`. Reads DISCORD_BOT_TOKEN from the environment, never prints it.
//
// 1. Discord keeps the size and a tiny blurred preview (a "thumbhash") of an image inside every message
//    that shows it, even after the file is gone. Read those from the posts found earlier.
// 2. Page through that server's image posts, and compare size and preview.
//
// Only GET requests. Prints where a matching image was posted, but not what anyone wrote.
import { createHash } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { thumbHashToRGBA } from "thumbhash";

const [backup, recovered, out, ...specs] = process.argv.slice(2);
const windows = new Map(specs.map((s) => { const [tag, days] = s.split("="); return [tag, days.split(",").map(Number)]; }));
const names = [...windows.keys()];
const DAY = 86_400_000n << 22n;
mkdirSync(out, { recursive: true });
if (readdirSync(out).length) throw new Error("output folder is not empty");
const deadline = Date.now() + 8 * 60_000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function api(path) {
  for (let i = 0; ; i++) {
    const res = await fetch("https://discord.com/api/v10" + path, {
      headers: { Authorization: `Bot ${process.env.DISCORD_BOT_TOKEN}`, "User-Agent": "DiscordBot (https://github.com, 1.0)" },
      signal: AbortSignal.timeout(30_000),
    });
    const json = await res.json().catch(() => ({}));
    if (![202, 429].includes(res.status) || i > 8) {
      // Slow down before the limit, not after it.
      if (res.headers.get("x-ratelimit-remaining") === "0") await sleep(Number(res.headers.get("x-ratelimit-reset-after")) * 1000 || 0);
      return { status: res.status, json };
    }
    await sleep((Number(json.retry_after) || 1.5) * 1000 + 100);
  }
}

// Every image in a message: attachments, embeds and forwarded messages.
const media = (m) => [
  ...(m.attachments ?? []).map((a) => ({ name: a.filename, url: a.url, width: a.width, height: a.height, hash: a.placeholder })),
  ...(m.embeds ?? []).flatMap((e) => [e.image, e.thumbnail, e.video]).filter(Boolean).map((x) => ({ name: "embed", source: x.url, url: x.proxy_url ?? x.url, width: x.width, height: x.height, hash: x.placeholder })),
  ...(m.message_snapshots ?? []).flatMap((s) => media(s.message ?? {})),
];
// The blurred preview as an 8x8 grid of colors.
const grids = new Map();
function grid(hash) {
  if (!grids.has(hash)) {
    try {
      const { w, h, rgba } = thumbHashToRGBA(Buffer.from(hash, "base64"));
      const g = [];
      for (let y = 0; y < 8; y++) for (let x = 0; x < 8; x++) {
        const i = 4 * (Math.floor(((y + 0.5) * h) / 8) * w + Math.floor(((x + 0.5) * w) / 8));
        g.push(rgba[i], rgba[i + 1], rgba[i + 2]);
      }
      grids.set(hash, g);
    } catch { grids.set(hash, null); }
  }
  return grids.get(hash);
}
// Average color difference, 0 to 255. The same picture saved again is usually under 6.
function difference(a, b) {
  const [x, y] = [grid(a), grid(b)];
  return x && y ? x.reduce((s, v, i) => s + Math.abs(v - y[i]), 0) / x.length : null;
}

const manifest = JSON.parse(readFileSync(join(backup, "manifest.json"), "utf8"));
const earlier = JSON.parse(readFileSync(join(recovered, "report.json"), "utf8")).report;
const targets = [];
for (const name of names) {
  const url = manifest.find((t) => t.tag === name).links.find((l) => l.kind === "discord attachment").url;
  const path = new URL(url).pathname;
  const [, , channelId, attachmentId] = path.split("/");
  const r = earlier.find((x) => x.tag === name);
  const looks = [];
  const posts = [];
  for (const f of r.found) {
    const [guild, channel, id] = f.link.split("/").slice(-3);
    const m = await api(`/channels/${channel}/messages/${id}`);
    if (m.status !== 200) { posts.push({ link: f.link, problem: m.status }); continue; }
    posts.push({ link: f.link, date: m.json.timestamp, by: m.json.author?.username, images: media(m.json).length });
    for (const x of media(m.json)) if (`${x.source ?? ""}${x.url}`.includes(attachmentId) && x.width) looks.push({ width: x.width, height: x.height, hash: x.hash });
    for (const x of media(m.json.referenced_message ?? {})) if (x.width) posts.at(-1).repliesToImage = true;
  }
  const look = looks.find((l) => l.hash) ?? looks[0];
  targets.push({ name, path, channelId, attachmentId, posts, look, near: [] });
}

const scans = [];
let matched = 0;
const guild = process.env.FP_GUILD;
for (const t of targets.filter((t) => t.look)) {
  const [back, ahead] = windows.get(t.name);
  const from = (BigInt(t.attachmentId) - BigInt(back) * DAY).toString();
  let before = (BigInt(t.attachmentId) + BigInt(ahead) * DAY).toString();
  // A preview that is almost one color matches everything, so then only the exact size counts.
  const g = t.look.hash && grid(t.look.hash);
  const spread = g ? Math.max(...g) - Math.min(...g) : 0;
  const plain = spread < 90;
  const scan = { tag: t.name, days: `${back} before to ${ahead} after`, spread, exactSizeOnly: plain, posts: 0, images: 0 };
  scans.push(scan);
  // Give each tag its share of the time that is left.
  const until = Date.now() + (deadline - Date.now()) / (targets.filter((x) => x.look).length - scans.length + 1);
  while (Date.now() < until) {
    const q = new URLSearchParams({ has: "image", limit: "25", include_nsfw: "true", min_id: from, max_id: before });
    const s = await api(`/guilds/${guild}/messages/search?${q}`);
    if (s.status !== 200) { scan.stopped = `HTTP ${s.status}`; break; }
    const messages = s.json.messages.flat();
    scan.total ??= s.json.total_results;
    if (!messages.length) { scan.finished = true; break; }
    for (const m of messages) {
      scan.posts++;
      for (const x of media(m)) {
        if (!x.width || !x.height) continue;
        scan.images++;
        if (`${x.source ?? ""}${x.url}`.includes(t.attachmentId)) continue; // the dead file itself
        const shape = Math.abs(Math.log((x.width / x.height) / (t.look.width / t.look.height)));
        const sameSize = x.width === t.look.width && x.height === t.look.height;
        if (!sameSize && (plain || shape > 0.03)) continue;
        const diff = t.look.hash && x.hash ? difference(t.look.hash, x.hash) : null;
        if (!sameSize && (diff === null || diff > 14)) continue;
        matched++;
        t.near.push({ diff: diff === null ? null : +diff.toFixed(1), sameSize, sameHash: x.hash === t.look.hash, size: `${x.width}x${x.height}`, name: x.name, date: m.timestamp, by: m.author?.username, link: `https://discord.com/channels/${guild}/${m.channel_id}/${m.id}`, url: x.url });
      }
    }
    const oldest = messages.map((m) => BigInt(m.id)).reduce((a, b) => (a < b ? a : b)).toString();
    scan.backTo = messages.map((m) => m.timestamp).sort()[0];
    if (oldest === before) { scan.finished = true; break; }
    before = oldest;
  }
}

let n = 0;
for (const t of targets) {
  t.near.sort((a, b) => (a.diff ?? 99) - (b.diff ?? 99));
  t.matches = t.near.length;
  const seen = new Set();
  const best = [];
  for (const c of t.near) {
    if (best.length >= 6) break;
    if (/^https:\/\/((cdn|media)\.discordapp\.(com|net)|images-ext-\d+\.discordapp\.net)\//.test(c.url)) {
      const res = await fetch(c.url, { signal: AbortSignal.timeout(60_000) }).catch(() => null);
      c.status = res?.status;
      if (res?.ok) {
        const bytes = Buffer.from(await res.arrayBuffer());
        const id = createHash("sha256").update(bytes).digest("hex");
        if (seen.has(id)) continue;
        seen.add(id);
        c.savedAs = `${t.name}-match-${++n}.${(res.headers.get("content-type") ?? "").split("/")[1]?.replace(/\W.*/, "") || "bin"}`;
        writeFileSync(join(out, c.savedAs), bytes);
      }
    }
    delete c.url;
    best.push(c);
  }
  t.near = best;
}
const result = { scans, matched, targets };
writeFileSync(join(out, "fingerprints.json"), JSON.stringify(result, null, 2));
console.log(JSON.stringify(result, null, 1));
