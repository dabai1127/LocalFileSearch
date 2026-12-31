ALTER TABLE roots ADD COLUMN ocr_language TEXT;
ALTER TABLE roots ADD COLUMN ocr_epoch INTEGER NOT NULL DEFAULT 0;
ALTER TABLE files ADD COLUMN ocr_status TEXT NOT NULL DEFAULT 'off';
ALTER TABLE files ADD COLUMN ocr_detail TEXT NOT NULL DEFAULT '';
ALTER TABLE chunks ADD COLUMN source TEXT NOT NULL DEFAULT 'text';

CREATE INDEX files_ocr_pending ON files(id) WHERE ocr_status='pending';
CREATE INDEX files_extension ON files(extension,modified DESC);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);

UPDATE files SET status='pending',detail='' WHERE extension IN ('xlsx','pptx') AND status='name';
UPDATE files SET category='document' WHERE extension IN ('ppt','pptx');
PRAGMA user_version=3;
