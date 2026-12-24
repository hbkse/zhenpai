-- Drop the tables of removed features. No code reads or writes them.
--
-- This deletes their rows for good: take a fresh backup before deploying it.
--
-- One statement per table, ordered so nothing dropped is still referenced. There
-- is deliberately no CASCADE: if something unexpected depends on one of these
-- tables, the migration fails, nothing is dropped, and the deploy stops.

-- Draft scheduling
DROP TABLE IF EXISTS public.draft_responses;
DROP TABLE IF EXISTS public.draft_sessions;

-- CS2 match stats and bets
DROP TABLE IF EXISTS public.cs2_match_bets;
DROP TABLE IF EXISTS public.cs2_player_stats;
DROP TABLE IF EXISTS public.cs2_matches;

-- Points. points_2025_10_02 owns the id sequence that points uses, so it goes second.
DROP TABLE IF EXISTS public.point_balances;
DROP TABLE IF EXISTS public.points;
DROP TABLE IF EXISTS public.points_2025_10_02;
DROP TABLE IF EXISTS public.processed_events;

-- User list (referenced by the bets and points tables above)
DROP TABLE IF EXISTS public.users;

-- Go to sleep
DROP TABLE IF EXISTS public.gotosleep;
