-- Printable release forms with their legal wording (README "Release forms"). The wording is a
-- Markdown template, built into the app or replaced by the company's own file on the NAS; the
-- company's name and address fill it in as the Producer.

-- ===== Who the Producer is =====
-- Printed on every release form. None: the form leaves a line to write it on.
ALTER TABLE app_settings
    ADD COLUMN company_name TEXT
        CONSTRAINT app_settings_company_name_ok
        CHECK (btrim(company_name) = company_name AND company_name <> ''
               AND length(company_name) <= 200),
    ADD COLUMN company_address TEXT
        CONSTRAINT app_settings_company_address_ok
        CHECK (btrim(company_address) = company_address AND company_address <> ''
               AND length(company_address) <= 500);

-- ===== What each printed form said =====
-- The form's text as printed, its fields filled in (Markdown), so a reprint says exactly what
-- the signed copy says even after the wording changes. Forms printed before this have none and
-- show today's wording.
ALTER TABLE talent_release_forms
    ADD COLUMN printed_text TEXT
        CONSTRAINT talent_release_forms_printed_text_ok CHECK (btrim(printed_text) <> '');
ALTER TABLE location_release_forms
    ADD COLUMN printed_text TEXT
        CONSTRAINT location_release_forms_printed_text_ok CHECK (btrim(printed_text) <> '');
