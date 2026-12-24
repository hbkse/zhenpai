// The Railway project behind zhenpai: every service, volume, bucket and setting.
//
// Committing this file changes nothing on Railway. Only `railway config apply`
// does, and it should only be run on a plan someone has read. See "Railway
// setup" in the README.
//
// preserve() means "keep whatever value Railway holds". Every secret uses it, so
// no secret value belongs in this file.
import { readFileSync } from "node:fs";
import { bucket, defineRailway, github, image, postgres, preserve, project, service, volume } from "railway/iac";

const REPO = "hbkse/zhenpai";
const REGION = "us-west2";

export default defineRailway(() => {
  // --- Database -------------------------------------------------------------
  // The prod database: Postgres 18, only reachable on Railway's private network.
  // Its data lives in the volume that postgres() creates. Never apply a plan that
  // deletes or replaces either of them.
  const database = postgres("database", { region: REGION });

  // The old Postgres 15 database, replaced on 24 December 2026. Nothing uses it.
  // It is kept as a way back until George says to delete it.
  const postgresData = volume("Postgres data", {
    region: REGION,
    sizeMB: 5000,
    allowOnlineResize: true,
    alerts: { usage: { "80": {}, "95": {}, "100": {} } },
  });

  const oldPostgres = service("Postgres", {
    source: image("ghcr.io/railwayapp-templates/timescale-postgis-ssl:pg15-ts2.12"),
    build: { builder: "NIXPACKS" },
    replicas: { [REGION]: 1 },
    networking: { privateNetworkEndpoint: "postgres", tcpProxies: { "5432": {} } },
    volumeMounts: { "/var/lib/postgresql/data": postgresData },
    env: {
      DATABASE_PRIVATE_URL: preserve(),
      DATABASE_URL:
        "postgresql://${{POSTGRES_USER}}:${{POSTGRES_PASSWORD}}@${{RAILWAY_TCP_PROXY_DOMAIN}}:${{RAILWAY_TCP_PROXY_PORT}}/${{POSTGRES_DB}}",
      NO_TS_TUNE: preserve(),
      PGDATA: preserve(),
      PGDATABASE: "${{POSTGRES_DB}}",
      PGHOST: "${{RAILWAY_TCP_PROXY_DOMAIN}}",
      PGHOST_PRIVATE: preserve(),
      PGPASSWORD: "${{POSTGRES_PASSWORD}}",
      PGPORT: "${{RAILWAY_TCP_PROXY_PORT}}",
      PGPORT_PRIVATE: preserve(),
      PGUSER: "${{POSTGRES_USER}}",
      POSTGRES_DB: preserve(),
      POSTGRES_PASSWORD: preserve(),
      POSTGRES_USER: preserve(),
      RAILWAY_RUN_UID: preserve(),
      SSL_CERT_DAYS: preserve(),
    },
  });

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
      DATABASE_URL: database.env.DATABASE_URL,
      DISCORD_BOT_TOKEN: preserve(),
      OWNER_ID: preserve(),
      PORT: preserve(),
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

  // Temporary: restores the newest backup and compares it with the live database.
  const restoreCheck = service("restore-check", {
    source: image("postgres:18-alpine"),
    start: `/bin/bash -c 'echo "$VERIFY_SCRIPT" | base64 -d > /tmp/verify.sh && exec bash /tmp/verify.sh'`,
    replicas: { [REGION]: 1 },
    deploy: { restartPolicyType: "NEVER" },
    env: {
      VERIFY_SCRIPT: readFileSync(new URL("./verify.sh", import.meta.url)).toString("base64"),
      LIVE_URL: database.env.DATABASE_URL,
      AWS_ACCESS_KEY_ID: "${{zhenpai-backups.ACCESS_KEY_ID}}",
      AWS_SECRET_ACCESS_KEY: "${{zhenpai-backups.SECRET_ACCESS_KEY}}",
      S3_BUCKET: "${{zhenpai-backups.BUCKET}}",
      S3_ENDPOINT: "${{zhenpai-backups.ENDPOINT}}",
      S3_REGION: "${{zhenpai-backups.REGION}}",
    },
  });

  return project("zhenpai", {
    id: "51e9946b-e9fd-4427-80b9-205092a03f12",
    variables: { managed: true },
    resources: [database, zhenpai, pgBackup, backups, oldPostgres, postgresData, restoreCheck],
  });
});
