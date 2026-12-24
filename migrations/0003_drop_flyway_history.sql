-- Drop the bookkeeping table of the migration tool used before sqlx. Only that
-- tool read it; sqlx keeps its own record in _sqlx_migrations.
DROP TABLE IF EXISTS public.flyway_schema_history;
