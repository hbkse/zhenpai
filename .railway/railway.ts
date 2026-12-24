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
  // The prod data lives in this volume. Never apply a plan that deletes or
  // replaces it or the Postgres service.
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

  // The Postgres 18 database that replaces it.
  const database = postgres("database", { region: REGION });

  // Temporary: copies the old database into the new one and compares them.
  const dbCopy = service("db-copy", {
    source: image("postgres:18"),
    start: `/bin/bash -c 'echo "$COPY_SCRIPT" | base64 -d > /tmp/copy.sh && exec bash /tmp/copy.sh'`,
    replicas: { [REGION]: 1 },
    deploy: { restartPolicyType: "NEVER" },
    env: {
      COPY_SCRIPT: readFileSync(new URL("./copy.sh", import.meta.url)).toString("base64"),
      SRC_URL: "${{Postgres.DATABASE_PRIVATE_URL}}",
      DST_URL: database.env.DATABASE_URL,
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
      DATABASE_URL: "${{Postgres.DATABASE_URL}}",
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
      DATABASE_URL: "${{Postgres.DATABASE_URL}}",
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
    resources: [database, dbCopy, oldPostgres, postgresData, zhenpai, pgBackup, backups],
  });
});
