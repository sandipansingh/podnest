-- The user inside the container that runs a scheduled job. Empty means that of the image.
ALTER TABLE crons ADD COLUMN run_as TEXT;
