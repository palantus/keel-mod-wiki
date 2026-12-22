CREATE TABLE wiki_page_files (
    page_id TEXT NOT NULL REFERENCES wiki_pages(id) ON DELETE CASCADE,
    file_ref TEXT NOT NULL REFERENCES files(file_ref) ON DELETE CASCADE,
    PRIMARY KEY (page_id, file_ref)
);

CREATE INDEX wiki_page_files_file_ref_idx ON wiki_page_files (file_ref);
