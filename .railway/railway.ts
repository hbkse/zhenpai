// The Railway project behind zhenpai: every service, volume, bucket and setting.
//
// Committing this file changes nothing on Railway. Only `railway config apply`
// does, and it should only be run on a plan someone has read. See "Railway
// setup" in the README.
//
// preserve() means "keep whatever value Railway holds". Every secret uses it, so
// no secret value belongs in this file.
import { bucket, defineRailway, github, image, mysql, preserve, project, service, volume } from "railway/iac";

const REPO = "hbkse/zhenpai";
const REGION = "us-west2";

// Shared by all three volumes: 5 GB, with usage alerts at 80%, 95% and 100%.
const VOLUME = {
  region: REGION,
  sizeMB: 5000,
  allowOnlineResize: true,
  alerts: { usage: { "80": {}, "95": {}, "100": {} } },
};

export default defineRailway(() => {
  // --- Database -------------------------------------------------------------
  // The prod data lives in this volume. Never apply a plan that deletes or
  // replaces it or the Postgres service.
  const postgresData = volume("Postgres data", VOLUME);

  const postgres = service("Postgres", {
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
  const botVolume = volume("zhenpai-volume-iFZm", VOLUME);

  const zhenpai = service("zhenpai", {
    // checkSuites is the dashboard's "Wait for CI".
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
    volumeMounts: { "/opt/app/data": botVolume },
    env: {
      APEX_API_KEY: preserve(),
      DATABASE_URL: "${{Postgres.DATABASE_URL}}",
      DISCORD_BOT_TOKEN: preserve(),
      OWNER_ID: preserve(),
      PORT: preserve(),
      TESTING_GUILD_ID: preserve(),

      // Left over from the Python bot. The Rust bot reads none of these.
      CS2_DEMO_DIRECTORY: preserve(),
      CS2_POINTS_GRAPH_URL: preserve(),
      FLASK_APP_HOST: preserve(),
      FLASK_APP_PROTOCOL: preserve(),
      GUELO_TEAMS_JSON_URL: preserve(),
      LIVE_MATCH_CHANNEL_ID: preserve(),
      MYSQL_DATABASE: "${{MySQL.MYSQLDATABASE}}",
      MYSQL_HOST: "${{MySQL.MYSQLHOST}}",
      MYSQL_PASSWORD: "${{MySQL.MYSQL_ROOT_PASSWORD}}",
      MYSQL_PORT: "${{MySQL.MYSQLPORT}}",
      MYSQL_USER: "${{MySQL.MYSQLUSER}}",
      PGDATABASE: "${{Postgres.PGDATABASE}}",
      PGHOST: "${{Postgres.PGHOST_PRIVATE}}",
      PGPASSWORD: "${{Postgres.PGPASSWORD}}",
      PGPORT: "${{Postgres.PGPORT_PRIVATE}}",
      PGUSER: "${{Postgres.PGUSER}}",
      TFT_TOOLS_BASE_URL: preserve(),
    },
  });

  // --- Backups --------------------------------------------------------------
  // pg-backup has no cronSchedule, so it only runs when it is deployed.
  const backups = bucket("zhenpai-backups", { region: "sjc" });

  const pgBackup = service("pg-backup", {
    source: github(REPO, { branch: "master", checkSuites: false, rootDirectory: "/backup" }),
    // Railway builds backup/Dockerfile whatever this builder says.
    build: { builder: "RAILPACK", buildEnvironment: "V3", watchPatterns: ["/backup/**"] },
    replicas: { [REGION]: 1 },
    deploy: { restartPolicyType: "NEVER" },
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

  // --- Old MySQL database ---------------------------------------------------
  // Stopped, and nothing in the Rust bot uses it. Its volume still holds data.
  const oldMysql = mysql("MySQL", { region: REGION, volume: VOLUME });
  oldMysql.deploy = {
    multiRegionConfig: { [REGION]: { numReplicas: 1 } },
    startCommand:
      "docker-entrypoint.sh mysqld --innodb-use-native-aio=0 --disable-log-bin --performance_schema=0 --innodb-buffer-pool-size=1G",
  };
  oldMysql.networking = { privateNetworkEndpoint: "mysql-3b0a9355" };
  // It ran mysql:8.3. mysql() would fill in mysql:9 instead, and applying that
  // would put a new major version on the existing data, so leave the image out.
  delete oldMysql.source;

  return project("zhenpai", {
    id: "51e9946b-e9fd-4427-80b9-205092a03f12",
    variables: { managed: true },
    resources: [postgres, postgresData, zhenpai, botVolume, pgBackup, backups, oldMysql],
  });
});
