CREATE TABLE wiki_revision_files (
    revision_id BIGINT NOT NULL REFERENCES wiki_revisions(id) ON DELETE CASCADE,
    file_ref TEXT NOT NULL REFERENCES files(file_ref) ON DELETE CASCADE,
    PRIMARY KEY (revision_id, file_ref)
);

CREATE INDEX wiki_revision_files_file_ref_idx ON wiki_revision_files (file_ref);

INSERT INTO wiki_revision_files (revision_id, file_ref)
SELECT DISTINCT revision.id, file.file_ref
FROM wiki_revisions AS revision
CROSS JOIN LATERAL regexp_matches(
    revision.body,
    '(?:/wiki/image/|/img/)([0-9A-Fa-f]{32})([^0-9A-Fa-f]|$)',
    'g'
) AS image_ref
JOIN files AS file ON file.file_ref = lower(image_ref[1]) AND file.deleted_at IS NULL
ON CONFLICT (revision_id, file_ref) DO NOTHING;
