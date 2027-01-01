-- Barcode lookup (#38) finds the Releases that have a barcode by its digits,
-- whichever way it was written ("4 988006 782730", "4988006782730").
CREATE INDEX releases_barcode_digits ON releases ((regexp_replace(barcode, '[^0-9]', '', 'g')));
