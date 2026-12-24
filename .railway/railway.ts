// The Railway project behind zhenpai: every service, volume, bucket and setting.
//
// Committing this file changes nothing on Railway. Only `railway config apply`
// does, and it should only be run on a plan someone has read. See "Railway
// setup" in the README.
//
// preserve() means "keep whatever value Railway holds". Every secret uses it, so
// no secret value belongs in this file.
import { bucket, defineRailway, github, postgres, preserve, project, service } from "railway/iac";

const REPO = "hbkse/zhenpai";
const REGION = "us-west2";

export default defineRailway(() => {
  // --- Database -------------------------------------------------------------
  // The prod database: Postgres 18, only reachable on Railway's private network.
  // Its data lives in the volume that postgres() creates. Never apply a plan that
  // deletes or replaces either of them.
  const database = postgres("database", { region: REGION });

  // --- Tag files ------------------------------------------------------------
  // The bot's copies of tag pictures. For some of them there is no other copy, so
  // never apply a plan that deletes or replaces this bucket.
  const tagFiles = bucket("zhenpai-tags", { region: "sjc" });

  // --- Bot ------------------------------------------------------------------
  const zhenpai = service("zhenpai", {
    // checkSuites is the dashboard's "Wait for CI". It is off: the repo has no CI.
    source: github(REPO, { branch: "master", checkSuites: false }),
    // Railway builds the root Dockerfile whatever this builder says.
    build: {
      builder: "NIXPACKS",
      buildEnvironment: "V3",
      watchPatterns: ["**", "!/backup/**", "!**/*.md"],
    },
    preDeploy: "zhenpai migrate",
    healthcheck: "/health",
    healthcheckTimeout: 120,
    replicas: { [REGION]: 1 },
    deploy: { preDeployTimeoutSeconds: 300 },
    networking: { serviceDomains: { "zhenpai-production.up.railway.app": { port: 5757 } } },
    env: {
      APEX_API_KEY: preserve(),
      CLAUDE_CODE_OAUTH_TOKEN: preserve(),
      CLAUDE_USER_IDS: preserve(),
      DATABASE_URL: database.env.DATABASE_URL,
      DISCORD_BOT_TOKEN: preserve(),
      OWNER_ID: preserve(),
      PORT: preserve(),
      TAG_BUCKET: "${{zhenpai-tags.BUCKET}}",
      TAG_BUCKET_ACCESS_KEY_ID: "${{zhenpai-tags.ACCESS_KEY_ID}}",
      TAG_BUCKET_ENDPOINT: "${{zhenpai-tags.ENDPOINT}}",
      TAG_BUCKET_REGION: "${{zhenpai-tags.REGION}}",
      TAG_BUCKET_SECRET_KEY: "${{zhenpai-tags.SECRET_ACCESS_KEY}}",
      TESTING_GUILD_ID: preserve(),
    },
  });

  // --- Backups --------------------------------------------------------------
  const backups = bucket("zhenpai-backups", { region: "sjc" });

  const pgBackup = service("pg-backup", {
    source: github(REPO, { branch: "master", checkSuites: false, rootDirectory: "/backup" }),
    // Railway builds backup/Dockerfile whatever this builder says.
    build: { builder: "RAILPACK", buildEnvironment: "V3", watchPatterns: ["/backup/**"] },
    replicas: { [REGION]: 1 },
    // Every day at 10:00 UTC.
    deploy: { cronSchedule: "0 10 * * *", restartPolicyType: "NEVER" },
    env: {
      AWS_ACCESS_KEY_ID: "${{zhenpai-backups.ACCESS_KEY_ID}}",
      AWS_SECRET_ACCESS_KEY: "${{zhenpai-backups.SECRET_ACCESS_KEY}}",
      DATABASE_URL: database.env.DATABASE_URL,
      MIN_KEEP: preserve(),
      RETENTION_DAYS: preserve(),
      S3_BUCKET: "${{zhenpai-backups.BUCKET}}",
      S3_ENDPOINT: "${{zhenpai-backups.ENDPOINT}}",
      S3_REGION: "${{zhenpai-backups.REGION}}",
    },
  });

  return project("zhenpai", {
    id: "51e9946b-e9fd-4427-80b9-205092a03f12",
    variables: { managed: true },
    resources: [database, zhenpai, tagFiles, pgBackup, backups],
  });
});
