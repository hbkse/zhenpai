// One-off: add a recovered file for one tag to the tag bucket and to import.json, which the bot reads
// when it starts. The bot links the file only if the tag still has the same content and no file.
// Usage: node add-tag-file.mjs <backup folder> <tag> <file> <name to post it as> [--apply]
// Reads TAG_BUCKET* from the environment. Needs `@aws-sdk/client-s3`. Never touches the database.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { extname, join } from "node:path";
import { GetObjectCommand, PutObjectCommand, S3Client } from "@aws-sdk/client-s3";

const [dir, name, file, postAs, flag] = process.argv.slice(2);
const env = process.env;
const Bucket = env.TAG_BUCKET;
if (!Bucket || /backup/i.test(Bucket)) throw new Error("TAG_BUCKET must be the tags bucket");
const s3 = new S3Client({
  endpoint: env.TAG_BUCKET_ENDPOINT,
  region: env.TAG_BUCKET_REGION,
  credentials: { accessKeyId: env.TAG_BUCKET_ACCESS_KEY_ID, secretAccessKey: env.TAG_BUCKET_SECRET_KEY },
  forcePathStyle: env.TAG_BUCKET_PATH_STYLE === "1", // only for testing
  requestChecksumCalculation: "WHEN_REQUIRED",
  responseChecksumValidation: "WHEN_REQUIRED",
});
const sha256 = (b) => createHash("sha256").update(b).digest("hex");
const read = async (Key) => Buffer.from(await (await s3.send(new GetObjectCommand({ Bucket, Key }))).Body.transformToByteArray());
async function upload(Key, Body) {
  await s3.send(new PutObjectCommand({ Bucket, Key, Body }));
  if (sha256(await read(Key)) !== sha256(Body)) throw new Error("the uploaded copy differs");
}

const tag = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8")).find((t) => t.tag === name);
const link = tag.links.find((l) => l.kind === "discord attachment");
if (link.outcome === "saved") throw new Error("this tag already has its file");
const body = readFileSync(file);
const item = { tag_id: tag.id, content: tag.content, key: sha256(body) + extname(postAs).toLowerCase(), name: postAs, url: link.url };
const items = JSON.parse(await read("import.json"));
const others = items.filter((i) => i.tag_id !== tag.id);
if (flag === "--apply") {
  await upload(item.key, body);
  await upload("import.json", Buffer.from(JSON.stringify([...others, item])));
}
console.log(JSON.stringify({ mode: flag === "--apply" ? "applied" : "dry run", tag: name, bytes: body.length, itemsBefore: items.length, itemsAfter: others.length + 1 }));
