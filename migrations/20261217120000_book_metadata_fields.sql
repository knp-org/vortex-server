-- Editable book details.
--
-- Books only carried title/plot/publisher/date/ISBN, so the manual metadata editor
-- had nowhere to put an author, a year or a language. Authors are stored the same
-- way movies/series store `creator`: one comma-separated text column, as entered.
-- Book series get the same author/year pair so a series page can show them.

ALTER TABLE books       ADD COLUMN author   TEXT;
ALTER TABLE books       ADD COLUMN year     INTEGER;
ALTER TABLE books       ADD COLUMN language TEXT;

ALTER TABLE book_series ADD COLUMN author TEXT;
ALTER TABLE book_series ADD COLUMN year   INTEGER;
