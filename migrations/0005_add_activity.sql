-- Activity stats: who chats where and when, and who is in which voice channel when.
-- Message text is never stored. All ids are Discord ids, all times are UTC.

-- One row per server, added when tracking starts there. Between them the columns say
-- which days have complete data, so that "not tracked" can be told apart from "nothing
-- happened".
CREATE TABLE activity_servers (
    guild_id bigint PRIMARY KEY,
    -- Live tracking of chat and voice started at this time.
    tracking_since timestamptz NOT NULL,
    -- Set once all readable chat from before tracking_since has been filled in.
    chat_history_done_at timestamptz,
    -- Set once the server's voice log posts have been turned into sessions.
    voice_history_done_at timestamptz,
    -- Time of the oldest voice log post, NULL if there were none.
    voice_history_from timestamptz
);

-- One row per message written by a person. Bots, webhooks, "X joined" style notices and
-- private threads are left out. Deleting a message in Discord doesn't delete its row.
CREATE TABLE activity_messages (
    message_id bigint PRIMARY KEY,
    guild_id bigint NOT NULL,
    -- For a message in a thread or forum post, the channel the thread belongs to.
    channel_id bigint NOT NULL,
    thread_id bigint,
    user_id bigint NOT NULL,
    sent_at timestamptz NOT NULL
);

-- user_id comes first so that opting out can find all of someone's rows.
CREATE INDEX activity_messages_user_idx ON activity_messages (user_id, guild_id, sent_at);
CREATE INDEX activity_messages_guild_idx ON activity_messages (guild_id, sent_at);

-- One row per stretch of time that a person was in one voice channel. Bots and the
-- server's AFK channel are left out.
CREATE TABLE activity_voice_sessions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id bigint NOT NULL,
    channel_id bigint NOT NULL,
    user_id bigint NOT NULL,
    started_at timestamptz NOT NULL,
    -- Never NULL. While the session is ongoing, this is the last time the bot saw the
    -- person there, and it moves forward every few seconds. Time the bot was offline is
    -- therefore never counted.
    ended_at timestamptz NOT NULL,
    ongoing boolean NOT NULL,
    -- False when the person was already there when the bot came (back) online, or when it
    -- didn't see them leave. The real stay was longer than the row says.
    started_exact boolean NOT NULL,
    ended_exact boolean NOT NULL,
    -- 'live', or 'voice_log' for sessions rebuilt from old voice log posts.
    source text NOT NULL CHECK (source IN ('live', 'voice_log')),
    CHECK (ended_at >= started_at)
);

-- Someone can only be in one voice channel per server.
CREATE UNIQUE INDEX activity_voice_sessions_ongoing_idx
    ON activity_voice_sessions (guild_id, user_id) WHERE ongoing;
CREATE INDEX activity_voice_sessions_user_idx
    ON activity_voice_sessions (user_id, guild_id, started_at);
CREATE INDEX activity_voice_sessions_channel_idx
    ON activity_voice_sessions (guild_id, channel_id, started_at);

-- People who turned tracking off, in every server at once. Someone is opted out while
-- opted_in_at is NULL. After opting back in, only activity from then on is recorded.
CREATE TABLE activity_opt_outs (
    user_id bigint PRIMARY KEY,
    opted_out_at timestamptz NOT NULL,
    opted_in_at timestamptz
);

-- How far reading old messages has got in each channel or thread. Everything from
-- oldest_id to newest_id has been read, so a restart carries on from there.
CREATE TABLE activity_channel_history (
    channel_id bigint PRIMARY KEY,
    guild_id bigint NOT NULL,
    oldest_id bigint NOT NULL,
    newest_id bigint NOT NULL,
    reached_start boolean NOT NULL
);
