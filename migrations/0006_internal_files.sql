UPDATE files AS file
SET is_internal = TRUE
WHERE NOT file.is_internal
  AND (
      EXISTS (
          SELECT 1
          FROM wiki_page_files AS image
          WHERE image.file_ref = file.file_ref
      )
      OR EXISTS (
          SELECT 1
          FROM wiki_revision_files AS image
          WHERE image.file_ref = file.file_ref
      )
  );
