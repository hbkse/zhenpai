-- Let a tag have the bot's own copy of its picture, and record when tags are used.
--
-- Only adds columns and a table. Every existing tag keeps its content as it is.

ALTER TABLE tags
    ADD COLUMN created_at timestamptz,
    -- The copy's name in the tag bucket, its filename, and the link in `content` it is a copy of.
    ADD COLUMN file_key text,
    ADD COLUMN file_name text,
    ADD COLUMN file_url text,
    ADD CONSTRAINT tags_file_all_or_nothing CHECK (num_nonnulls(file_key, file_name, file_url) IN (0, 3));

-- A separate step, so that tags saved before now have no date instead of a wrong one.
ALTER TABLE tags ALTER COLUMN created_at SET DEFAULT now();

CREATE TABLE tag_uses (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tag_id integer NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    used_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX tag_uses_tag_id_used_at_idx ON tag_uses (tag_id, used_at);
