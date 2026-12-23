ALTER TABLE wiki_pages
    DROP CONSTRAINT wiki_pages_read_access_check,
    DROP CONSTRAINT wiki_pages_write_access_check,
    ADD CONSTRAINT wiki_pages_read_access_check
        CHECK (read_access IN ('private', 'shared', 'public', 'role', 'permission', 'users', 'inherit')),
    ADD CONSTRAINT wiki_pages_write_access_check
        CHECK (write_access IN ('private', 'shared', 'public', 'role', 'permission', 'users', 'inherit'));

ALTER TABLE wiki_revisions
    DROP CONSTRAINT wiki_revisions_read_access_check,
    DROP CONSTRAINT wiki_revisions_write_access_check,
    ADD CONSTRAINT wiki_revisions_read_access_check
        CHECK (read_access IN ('private', 'shared', 'public', 'role', 'permission', 'users', 'inherit')),
    ADD CONSTRAINT wiki_revisions_write_access_check
        CHECK (write_access IN ('private', 'shared', 'public', 'role', 'permission', 'users', 'inherit'));
