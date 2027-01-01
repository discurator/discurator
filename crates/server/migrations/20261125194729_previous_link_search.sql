-- The Link search that ended before the latest one started, as its
-- `LinkSearch` was then (#710), so the page can show it while another runs.
ALTER TABLE link_searches ADD COLUMN previous jsonb;
