-- Baseline: the schema produced by the Flyway migrations V1-V17 (kept in ci/flyway-history/).
--
-- Production already has this schema, so the whole migration is skipped when the
-- `tags` table exists. On a fresh database (local dev, CI) it creates everything.
-- CI checks that a fresh baseline matches a Flyway-history replay exactly.
--
-- Tables for removed features (cs2_*, points*, point_balances, processed_events,
-- gotosleep) are kept so the schema matches prod; drop them in a later migration.

DO $baseline$
BEGIN
    IF to_regclass('public.tags') IS NOT NULL THEN
        RAISE NOTICE 'existing schema found, baseline skipped';
        RETURN;
    END IF;

    CREATE TABLE public.cs2_match_bets (
        id integer NOT NULL,
        cs_match_id integer NOT NULL,
        user_id bigint NOT NULL,
        amount integer NOT NULL,
        team_name character varying(255) NOT NULL,
        odds numeric(10,4) NOT NULL,
        payout integer,
        active boolean DEFAULT true,
        created_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP
    );

    CREATE SEQUENCE public.cs2_match_bets_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.cs2_match_bets_id_seq OWNED BY public.cs2_match_bets.id;

    CREATE TABLE public.cs2_matches (
        matchid integer NOT NULL,
        start_time timestamp without time zone NOT NULL,
        end_time timestamp without time zone NOT NULL,
        winner character varying(255) NOT NULL,
        mapname character varying(64) NOT NULL,
        team1_score integer NOT NULL,
        team2_score integer NOT NULL,
        team1_name character varying(255) NOT NULL,
        team2_name character varying(255) NOT NULL
    );

    CREATE TABLE public.cs2_player_stats (
        id integer NOT NULL,
        matchid integer NOT NULL,
        steamid64 bigint NOT NULL,
        team_name character varying(255) NOT NULL,
        name character varying(255) NOT NULL,
        kills integer NOT NULL,
        deaths integer NOT NULL,
        damage integer NOT NULL,
        assists integer NOT NULL,
        enemy5ks integer NOT NULL,
        enemy4ks integer NOT NULL,
        enemy3ks integer NOT NULL,
        enemy2ks integer NOT NULL,
        utility_count integer NOT NULL,
        utility_damage integer NOT NULL,
        utility_successes integer NOT NULL,
        utility_enemies integer NOT NULL,
        flash_count integer NOT NULL,
        flash_successes integer NOT NULL,
        health_points_removed_total integer NOT NULL,
        health_points_dealt_total integer NOT NULL,
        shots_fired_total integer NOT NULL,
        shots_on_target_total integer NOT NULL,
        v1_count integer NOT NULL,
        v1_wins integer NOT NULL,
        v2_count integer NOT NULL,
        v2_wins integer NOT NULL,
        entry_count integer NOT NULL,
        entry_wins integer NOT NULL,
        equipment_value integer NOT NULL,
        money_saved integer NOT NULL,
        kill_reward integer NOT NULL,
        live_time integer NOT NULL,
        head_shot_kills integer NOT NULL,
        cash_earned integer NOT NULL,
        enemies_flashed integer NOT NULL
    );

    CREATE SEQUENCE public.cs2_player_stats_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.cs2_player_stats_id_seq OWNED BY public.cs2_player_stats.id;

    CREATE TABLE public.draft_responses (
        id integer NOT NULL,
        session_id integer NOT NULL,
        user_id bigint NOT NULL,
        is_out boolean DEFAULT false NOT NULL,
        availability text DEFAULT '{}'::text NOT NULL,
        note text,
        updated_at timestamp without time zone DEFAULT now() NOT NULL
    );

    CREATE SEQUENCE public.draft_responses_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.draft_responses_id_seq OWNED BY public.draft_responses.id;

    CREATE TABLE public.draft_sessions (
        id integer NOT NULL,
        guild_id bigint NOT NULL,
        channel_id bigint NOT NULL,
        announcement_message_id bigint,
        organizer_id bigint NOT NULL,
        role_id bigint NOT NULL,
        name text DEFAULT 'Draft'::text NOT NULL,
        candidate_days text NOT NULL,
        hour_start integer NOT NULL,
        hour_end integer NOT NULL,
        deadline timestamp without time zone NOT NULL,
        status text DEFAULT 'collecting'::text NOT NULL,
        reminder_stage integer DEFAULT 0 NOT NULL,
        day_of_reminder_sent boolean DEFAULT false NOT NULL,
        picked_slot timestamp without time zone,
        created_at timestamp without time zone DEFAULT now() NOT NULL
    );

    CREATE SEQUENCE public.draft_sessions_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.draft_sessions_id_seq OWNED BY public.draft_sessions.id;

    CREATE TABLE public.gotosleep (
        id integer NOT NULL,
        user_id bigint NOT NULL,
        active boolean NOT NULL,
        monday_start_time time without time zone,
        monday_end_time time without time zone,
        tuesday_start_time time without time zone,
        tuesday_end_time time without time zone,
        wednesday_start_time time without time zone,
        wednesday_end_time time without time zone,
        thursday_start_time time without time zone,
        thursday_end_time time without time zone,
        friday_start_time time without time zone,
        friday_end_time time without time zone,
        saturday_start_time time without time zone,
        saturday_end_time time without time zone,
        sunday_start_time time without time zone,
        sunday_end_time time without time zone
    );

    CREATE SEQUENCE public.gotosleep_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.gotosleep_id_seq OWNED BY public.gotosleep.id;

    CREATE TABLE public.point_balances (
        discord_id bigint NOT NULL,
        current_balance integer DEFAULT 0 NOT NULL,
        last_updated timestamp without time zone DEFAULT CURRENT_TIMESTAMP,
        last_transaction_id integer
    );

    CREATE TABLE public.points_2025_10_02 (
        id integer NOT NULL,
        discord_id bigint NOT NULL,
        change_value integer NOT NULL,
        created_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP,
        category character varying(50) NOT NULL,
        reason text,
        event_source character varying(100),
        event_source_id integer
    );

    CREATE SEQUENCE public.points_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.points_id_seq OWNED BY public.points_2025_10_02.id;

    CREATE TABLE public.points (
        id integer DEFAULT nextval('public.points_id_seq'::regclass) NOT NULL,
        discord_id bigint NOT NULL,
        change_value integer NOT NULL,
        created_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP,
        category character varying(50) NOT NULL,
        reason text,
        event_source character varying(100),
        event_source_id integer
    );

    CREATE TABLE public.processed_events (
        id integer NOT NULL,
        event_source character varying(100) NOT NULL,
        event_source_id integer NOT NULL,
        processed_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP
    );

    CREATE SEQUENCE public.processed_events_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.processed_events_id_seq OWNED BY public.processed_events.id;

    CREATE TABLE public.remindme (
        id integer NOT NULL,
        guild_id bigint,
        user_id bigint NOT NULL,
        channel_id bigint,
        remind_time timestamp without time zone NOT NULL,
        content character varying(4800) NOT NULL,
        created_on timestamp without time zone DEFAULT CURRENT_TIMESTAMP,
        sent_on timestamp without time zone,
        deleted_on timestamp without time zone,
        reminder_type character varying(20) DEFAULT 'private'::character varying NOT NULL
    );

    CREATE SEQUENCE public.remindme_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.remindme_id_seq OWNED BY public.remindme.id;

    CREATE TABLE public.tags (
        id integer NOT NULL,
        guild_id bigint NOT NULL,
        user_id bigint NOT NULL,
        tag character varying(255) NOT NULL,
        content character varying(4800) NOT NULL
    );

    CREATE SEQUENCE public.tags_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.tags_id_seq OWNED BY public.tags.id;

    CREATE TABLE public.ten_minute_channels (
        id integer NOT NULL,
        guild_id bigint NOT NULL,
        channel_id bigint NOT NULL,
        delete_after_minutes integer DEFAULT 10 NOT NULL,
        created_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP
    );

    CREATE SEQUENCE public.ten_minute_channels_id_seq
        AS integer
        START WITH 1
        INCREMENT BY 1
        NO MINVALUE
        NO MAXVALUE
        CACHE 1;

    ALTER SEQUENCE public.ten_minute_channels_id_seq OWNED BY public.ten_minute_channels.id;

    CREATE TABLE public.users (
        discord_id bigint NOT NULL,
        discord_username character varying(255) NOT NULL,
        steamid64 bigint
    );

    CREATE TABLE public.voice_log_config (
        guild_id bigint NOT NULL,
        log_channel_id bigint NOT NULL,
        enabled boolean DEFAULT true,
        updated_at timestamp without time zone DEFAULT CURRENT_TIMESTAMP
    );

    ALTER TABLE ONLY public.cs2_match_bets ALTER COLUMN id SET DEFAULT nextval('public.cs2_match_bets_id_seq'::regclass);

    ALTER TABLE ONLY public.cs2_player_stats ALTER COLUMN id SET DEFAULT nextval('public.cs2_player_stats_id_seq'::regclass);

    ALTER TABLE ONLY public.draft_responses ALTER COLUMN id SET DEFAULT nextval('public.draft_responses_id_seq'::regclass);

    ALTER TABLE ONLY public.draft_sessions ALTER COLUMN id SET DEFAULT nextval('public.draft_sessions_id_seq'::regclass);

    ALTER TABLE ONLY public.gotosleep ALTER COLUMN id SET DEFAULT nextval('public.gotosleep_id_seq'::regclass);

    ALTER TABLE ONLY public.points_2025_10_02 ALTER COLUMN id SET DEFAULT nextval('public.points_id_seq'::regclass);

    ALTER TABLE ONLY public.processed_events ALTER COLUMN id SET DEFAULT nextval('public.processed_events_id_seq'::regclass);

    ALTER TABLE ONLY public.remindme ALTER COLUMN id SET DEFAULT nextval('public.remindme_id_seq'::regclass);

    ALTER TABLE ONLY public.tags ALTER COLUMN id SET DEFAULT nextval('public.tags_id_seq'::regclass);

    ALTER TABLE ONLY public.ten_minute_channels ALTER COLUMN id SET DEFAULT nextval('public.ten_minute_channels_id_seq'::regclass);

    ALTER TABLE ONLY public.cs2_match_bets
        ADD CONSTRAINT cs2_match_bets_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.cs2_matches
        ADD CONSTRAINT cs2_matches_pkey PRIMARY KEY (matchid);

    ALTER TABLE ONLY public.cs2_player_stats
        ADD CONSTRAINT cs2_player_stats_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.draft_responses
        ADD CONSTRAINT draft_responses_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.draft_responses
        ADD CONSTRAINT draft_responses_session_id_user_id_key UNIQUE (session_id, user_id);

    ALTER TABLE ONLY public.draft_sessions
        ADD CONSTRAINT draft_sessions_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.gotosleep
        ADD CONSTRAINT gotosleep_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.point_balances
        ADD CONSTRAINT point_balances_pkey PRIMARY KEY (discord_id);

    ALTER TABLE ONLY public.points_2025_10_02
        ADD CONSTRAINT points_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.points
        ADD CONSTRAINT points_pkey1 PRIMARY KEY (id);

    ALTER TABLE ONLY public.processed_events
        ADD CONSTRAINT processed_events_event_source_event_source_id_key UNIQUE (event_source, event_source_id);

    ALTER TABLE ONLY public.processed_events
        ADD CONSTRAINT processed_events_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.remindme
        ADD CONSTRAINT remindme_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.tags
        ADD CONSTRAINT tags_guild_id_tag_key UNIQUE (guild_id, tag);

    ALTER TABLE ONLY public.tags
        ADD CONSTRAINT tags_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.ten_minute_channels
        ADD CONSTRAINT ten_minute_channels_guild_id_channel_id_key UNIQUE (guild_id, channel_id);

    ALTER TABLE ONLY public.ten_minute_channels
        ADD CONSTRAINT ten_minute_channels_pkey PRIMARY KEY (id);

    ALTER TABLE ONLY public.users
        ADD CONSTRAINT users_pkey PRIMARY KEY (discord_id);

    ALTER TABLE ONLY public.voice_log_config
        ADD CONSTRAINT voice_log_config_pkey PRIMARY KEY (guild_id);

    CREATE INDEX idx_cs2_match_bets_active ON public.cs2_match_bets USING btree (active);

    CREATE INDEX idx_cs2_match_bets_match_id ON public.cs2_match_bets USING btree (cs_match_id);

    CREATE INDEX idx_cs2_match_bets_user_id ON public.cs2_match_bets USING btree (user_id);

    CREATE INDEX idx_cs2_player_stats_matchid ON public.cs2_player_stats USING btree (matchid);

    CREATE INDEX idx_cs2_player_stats_steamid64 ON public.cs2_player_stats USING btree (steamid64);

    CREATE INDEX idx_draft_responses_session ON public.draft_responses USING btree (session_id);

    CREATE INDEX idx_draft_sessions_status ON public.draft_sessions USING btree (status);

    CREATE INDEX idx_point_balances_current_balance ON public.point_balances USING btree (current_balance);

    CREATE INDEX idx_point_balances_last_updated ON public.point_balances USING btree (last_updated);

    CREATE INDEX idx_points_category ON public.points_2025_10_02 USING btree (category);

    CREATE INDEX idx_points_created_at ON public.points_2025_10_02 USING btree (created_at);

    CREATE INDEX idx_points_discord_id ON public.points_2025_10_02 USING btree (discord_id);

    CREATE INDEX idx_processed_events_processed_at ON public.processed_events USING btree (processed_at);

    CREATE INDEX idx_processed_events_source_id ON public.processed_events USING btree (event_source, event_source_id);

    CREATE INDEX idx_remind_time ON public.remindme USING btree (remind_time);

    CREATE INDEX idx_ten_minute_channels_guild ON public.ten_minute_channels USING btree (guild_id);

    CREATE INDEX points_category_idx ON public.points USING btree (category);

    CREATE INDEX points_created_at_idx ON public.points USING btree (created_at);

    CREATE INDEX points_discord_id_idx ON public.points USING btree (discord_id);

    ALTER TABLE ONLY public.cs2_match_bets
        ADD CONSTRAINT cs2_match_bets_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(discord_id);

    ALTER TABLE ONLY public.cs2_player_stats
        ADD CONSTRAINT cs2_player_stats_matchid_fkey FOREIGN KEY (matchid) REFERENCES public.cs2_matches(matchid);

    ALTER TABLE ONLY public.draft_responses
        ADD CONSTRAINT draft_responses_session_id_fkey FOREIGN KEY (session_id) REFERENCES public.draft_sessions(id) ON DELETE CASCADE;

    ALTER TABLE ONLY public.point_balances
        ADD CONSTRAINT point_balances_discord_id_fkey FOREIGN KEY (discord_id) REFERENCES public.users(discord_id);

    ALTER TABLE ONLY public.point_balances
        ADD CONSTRAINT point_balances_last_transaction_id_fkey FOREIGN KEY (last_transaction_id) REFERENCES public.points(id);

    ALTER TABLE ONLY public.points_2025_10_02
        ADD CONSTRAINT points_discord_id_fkey FOREIGN KEY (discord_id) REFERENCES public.users(discord_id);
END
$baseline$;
