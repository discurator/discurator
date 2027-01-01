-- A household's worth of made-up data, for trying lists, filters and search
-- at scale (#31): 3,000 Releases by about 600 Artists (a third Japanese,
-- with ja-Latn Variants of their names and the titles), with Media and
-- Tracks, and about 3,300 Copies in three Collections, on a tree of
-- Locations, with graded Discs and sleeves. Track titles are made like
-- Release titles (so a search for one finds Tracks of other Releases too),
-- some Tracks have an Artist credit of their own ("X feat. Y"), and some
-- last Media of a set have a title ("Bonus Disc", 特典盤).
--
-- Deterministic (setseed): the same data every time. Load it once into a
-- migrated database (its Collection and Location names would clash the
-- second time). It adds its own Users (issuer "seed"); a dev sign-in sees
-- everything through household access:
--
--   docker exec -i discurator-dev-pg psql -q -v ON_ERROR_STOP=1 \
--       -U discurator -d <database> < crates/server/tests/fixtures/seed.sql
--
-- tests/listing.rs loads it the same way.
--
-- A smaller household of the same kind, its first Releases, when
-- `seed.releases` is set first (`SET seed.releases = 300`): for tests that
-- change things, since in debug builds the history check hashes every
-- object before and after each change, about a second each way at 3,000
-- Releases (#970).

-- 1 to n, at random.
CREATE FUNCTION pg_temp.pick(n int) RETURNS int LANGUAGE sql AS 'SELECT 1 + floor(random() * n)::int';

DO $seed$
#variable_conflict use_variable
<<seed>>
DECLARE
    -- Japanese words, with their romanisations, for titles.
    jp_words text[] := ARRAY['夜', '空', '海', '花', '風', '雨', '星', '月', '夢', '光', '心', '恋',
                             '街', '雪', '春', '夏', '秋', '冬', '君', '声', '涙', '道', '森', '桜'];
    jp_romaji text[] := ARRAY['Yoru', 'Sora', 'Umi', 'Hana', 'Kaze', 'Ame', 'Hoshi', 'Tsuki',
                              'Yume', 'Hikari', 'Kokoro', 'Koi', 'Machi', 'Yuki', 'Haru', 'Natsu',
                              'Aki', 'Fuyu', 'Kimi', 'Koe', 'Namida', 'Michi', 'Mori', 'Sakura'];
    -- Japanese family and given names, with their romanisations.
    jp_family text[] := ARRAY['宇多田', '椎名', '山下', '竹内', '中島', '松任谷', '坂本', '細野',
                              '大貫', '吉田', '佐藤', '鈴木', '高橋', '小林', '加藤', '渡辺'];
    jp_family_romaji text[] := ARRAY['Utada', 'Shiina', 'Yamashita', 'Takeuchi', 'Nakajima',
                                     'Matsutōya', 'Sakamoto', 'Hosono', 'Ōnuki', 'Yoshida', 'Satō',
                                     'Suzuki', 'Takahashi', 'Kobayashi', 'Katō', 'Watanabe'];
    jp_given text[] := ARRAY['ヒカル', '林檎', '達郎', 'まりや', 'みゆき', '由実', '龍一', '晴臣',
                             '妙子', '美奈子', '健', '聡', '愛'];
    jp_given_romaji text[] := ARRAY['Hikaru', 'Ringo', 'Tatsurō', 'Mariya', 'Miyuki', 'Yumi',
                                    'Ryūichi', 'Haruomi', 'Taeko', 'Minako', 'Ken', 'Satoshi',
                                    'Ai'];
    -- Western names and words, some with accents.
    first_names text[] := ARRAY['Anna', 'Léa', 'Jörg', 'Søren', 'Zoë', 'Marc', 'Chloé', 'José',
                                'Ingrid', 'Émile', 'Nina', 'Olaf', 'Renée', 'Tom', 'Ana'];
    last_names text[] := ARRAY['Müller', 'Dubois', 'Lindqvist', 'García', 'Novák', 'Fontaine',
                               'Berg', 'O''Brien', 'Kowalski', 'Ångström', 'Moreau', 'Silva',
                               'Hart', 'Reyes', 'Holm'];
    adjectives text[] := ARRAY['Blue', 'Electric', 'Silent', 'Golden', 'Café', 'Broken', 'Midnight',
                               'Paper', 'Velvet', 'Señor', 'Northern', 'Crystal'];
    nouns text[] := ARRAY['Hearts', 'Dreams', 'Rivers', 'Lights', 'Garden', 'Machine', 'Summer',
                          'Highway', 'Kingdom', 'Ocean', 'Fantômes', 'Mirrors'];
    -- Words for Western Track titles, and titles for Media.
    song_words text[] := ARRAY['Love', 'Night', 'Rain', 'Home', 'Fire', 'Dance', 'Heart', 'Road',
                               'Morning', 'Goodbye', 'Stars', 'Shadow', 'Wild', 'Little', 'Sweet',
                               'Lonely', 'Forever', 'Tonight', 'Déjà Vu', 'Café', 'Señorita',
                               'Mañana'];
    medium_titles text[] := ARRAY['Bonus Disc', 'Live', 'Remixes', 'Demos', 'Instrumentals'];
    jp_medium_titles text[] := ARRAY['特典盤', 'ライブ盤', 'リミックス盤'];
    jp_medium_romaji text[] := ARRAY['Tokuten-ban', 'Raibu-ban', 'Rimikkusu-ban'];
    labels text[] := ARRAY['Toshiba EMI', 'Sony Music', 'Victor', 'Warner', 'Polydor', 'EMI',
                           'Columbia', 'Island', 'Rough Trade', 'Sub Pop'];
    prefixes text[] := ARRAY['TOCT', 'SRCL', 'VICL', 'WPCL', 'POCH', 'CDP', 'CK', 'ILPS',
                             'RTRADE', 'SP'];
    genres text[] := ARRAY['Pop', 'Rock', 'Jazz', 'Electronic', 'Folk', 'Classical', 'Hip Hop',
                           'Soul'];
    countries text[] := ARRAY['US', 'GB', 'DE', 'FR', 'SE', 'XE'];
    grades condition[] := enum_range(NULL::condition);
    sleeves sleeve_condition[] := enum_range(NULL::sleeve_condition);

    kim bigint;
    sam bigint;
    collection_ids bigint[];
    location_ids bigint[] := ARRAY[]::bigint[];
    jp_artists bigint[] := ARRAY[]::bigint[];
    western_artists bigint[] := ARRAY[]::bigint[];

    top bigint;
    shelf bigint;
    box bigint;
    name_id bigint;
    artist_id bigint;
    title_id bigint;
    credit_id bigint;
    release_id bigint;
    medium_id bigint;
    copy_id bigint;
    japanese boolean;
    w1 int;
    w2 int;
    label_index int;
    catno text;
    barcode text;
    country text;
    genre text;
    release_date text;
    copies int;
    media int;
    medium_title_id bigint;
    lead bigint;
    guest bigint;
    track_credit_id bigint;
    track_id bigint;
    picks1 int[];
    picks2 int[];
    releases int := coalesce(nullif(current_setting('seed.releases', true), '')::int, 3000);
BEGIN
    PERFORM setseed(0.31);

    INSERT INTO users (issuer, subject, name) VALUES ('seed', 'kim', 'Kim Seed')
        ON CONFLICT (issuer, subject) DO UPDATE SET name = EXCLUDED.name
        RETURNING id INTO kim;
    INSERT INTO users (issuer, subject, name) VALUES ('seed', 'sam', 'Sam Seed')
        ON CONFLICT (issuer, subject) DO UPDATE SET name = EXCLUDED.name
        RETURNING id INTO sam;
    WITH made AS (
        INSERT INTO collections (owner_id, name)
        VALUES (kim, 'Seed CDs'), (kim, 'Seed vinyl'), (sam, 'Seed CDs')
        RETURNING id
    )
    SELECT array_agg(id ORDER BY id) INTO collection_ids FROM made;

    -- Two rooms, shelves in them, boxes on the shelves.
    FOR room IN 1..2 LOOP
        INSERT INTO locations (name)
        VALUES ((ARRAY['Seed living room', 'Seed attic'])[room])
        RETURNING id INTO top;
        location_ids := location_ids || top;
        FOR s IN 1..3 LOOP
            INSERT INTO locations (parent_id, name) VALUES (top, 'Shelf ' || s) RETURNING id INTO shelf;
            location_ids := location_ids || shelf;
            FOR b IN 1..3 LOOP
                INSERT INTO locations (parent_id, name) VALUES (shelf, 'Box ' || chr(64 + b))
                RETURNING id INTO box;
                location_ids := location_ids || box;
            END LOOP;
        END LOOP;
    END LOOP;

    -- Japanese Artists: the name as written, romanised given name first,
    -- sorted by family name.
    FOR f IN 1..array_length(jp_family, 1) LOOP
        FOR g IN 1..array_length(jp_given, 1) LOOP
            INSERT INTO texts (original) VALUES (jp_family[f] || jp_given[g]) RETURNING id INTO name_id;
            INSERT INTO text_variants (text_id, tag, value)
            VALUES (name_id, 'ja-Latn', jp_given_romaji[g] || ' ' || jp_family_romaji[f]);
            INSERT INTO artists (name_id, sort_name)
            VALUES (name_id, jp_family_romaji[f] || ', ' || jp_given_romaji[g])
            RETURNING id INTO artist_id;
            jp_artists := jp_artists || artist_id;
        END LOOP;
    END LOOP;
    -- Western Artists, and bands sorted without their "The".
    FOR f IN 1..array_length(first_names, 1) LOOP
        FOR l IN 1..array_length(last_names, 1) LOOP
            INSERT INTO texts (original) VALUES (first_names[f] || ' ' || last_names[l])
            RETURNING id INTO name_id;
            INSERT INTO artists (name_id, sort_name)
            VALUES (name_id, last_names[l] || ', ' || first_names[f])
            RETURNING id INTO artist_id;
            western_artists := western_artists || artist_id;
        END LOOP;
    END LOOP;
    FOR a IN 1..array_length(adjectives, 1) LOOP
        FOR n IN 1..array_length(nouns, 1) LOOP
            INSERT INTO texts (original) VALUES ('The ' || adjectives[a] || ' ' || nouns[n])
            RETURNING id INTO name_id;
            INSERT INTO artists (name_id, sort_name)
            VALUES (name_id, adjectives[a] || ' ' || nouns[n] || ', The')
            RETURNING id INTO artist_id;
            western_artists := western_artists || artist_id;
        END LOOP;
    END LOOP;

    FOR r IN 1..releases LOOP
        japanese := random() < 0.35;

        -- The title: two words, a Japanese one with its romanisation.
        IF japanese THEN
            w1 := pg_temp.pick(array_length(jp_words, 1));
            w2 := pg_temp.pick(array_length(jp_words, 1));
            INSERT INTO texts (original) VALUES (jp_words[w1] || 'の' || jp_words[w2])
            RETURNING id INTO title_id;
            INSERT INTO text_variants (text_id, tag, value)
            VALUES (title_id, 'ja-Latn', jp_romaji[w1] || ' no ' || jp_romaji[w2]);
        ELSE
            w1 := pg_temp.pick(array_length(adjectives, 1));
            w2 := pg_temp.pick(array_length(nouns, 1));
            INSERT INTO texts (original)
            VALUES (adjectives[w1] || ' ' || nouns[w2]
                    || CASE WHEN random() < 0.2 THEN ' ' || (2 + floor(random() * 4))::text ELSE '' END)
            RETURNING id INTO title_id;
        END IF;

        -- The credit: one Artist, sometimes two.
        INSERT INTO artist_credits DEFAULT VALUES RETURNING id INTO credit_id;
        FOR p IN 0..CASE WHEN random() < 0.15 THEN 1 ELSE 0 END LOOP
            IF japanese THEN
                artist_id := jp_artists[pg_temp.pick(array_length(jp_artists, 1))];
            ELSE
                artist_id := western_artists[pg_temp.pick(array_length(western_artists, 1))];
            END IF;
            -- The same Artist twice in one credit is allowed but unlikely;
            -- skip it to keep the data plausible.
            CONTINUE WHEN EXISTS (
                SELECT 1 FROM artist_credit_entries e
                WHERE e.credit_id = seed.credit_id AND e.artist_id = seed.artist_id
            );
            IF p = 0 THEN
                lead := artist_id;
            END IF;
            INSERT INTO artist_credit_entries (credit_id, position, artist_id, join_phrase)
            VALUES (credit_id, p, artist_id, '');
            UPDATE artist_credit_entries SET join_phrase = ' & '
            WHERE artist_credit_entries.credit_id = seed.credit_id
              AND artist_credit_entries.position = p - 1;
        END LOOP;

        release_date := CASE
            WHEN random() < 0.08 THEN NULL
            ELSE (1965 + floor(random() * 60))::text
                 || CASE WHEN random() < 0.7
                         THEN '-' || lpad((1 + floor(random() * 12))::text, 2, '0')
                              || CASE WHEN random() < 0.6
                                      THEN '-' || lpad((1 + floor(random() * 28))::text, 2, '0')
                                      ELSE '' END
                         ELSE '' END
        END;
        label_index := pg_temp.pick(array_length(labels, 1));
        -- Drawn before the insert, in the order they always were.
        catno := CASE WHEN random() < 0.9
                      THEN prefixes[label_index] || '-' || lpad(r::text, 5, '0') END;
        barcode := CASE WHEN random() < 0.8
                        THEN CASE WHEN japanese THEN '49880' ELSE '07464' END || lpad(r::text, 8, '0') END;
        country := CASE WHEN japanese THEN 'JP'
                        ELSE countries[pg_temp.pick(array_length(countries, 1))] END;
        genre := CASE WHEN random() < 0.9 THEN genres[pg_temp.pick(array_length(genres, 1))] END;
        INSERT INTO releases (title_id, artist_credit_id, date, barcode,
                              country, genres, musicbrainz_id, discogs_id, created_at)
        VALUES (
            title_id, credit_id, release_date, barcode, country,
            CASE WHEN genre IS NULL THEN '{}'::text[] ELSE ARRAY[genre] END,
            CASE WHEN random() < 0.4 THEN md5('mb' || r)::uuid END,
            CASE WHEN random() < 0.5 THEN 9000000 + r END,
            now() - make_interval(days => 3000 - r)
        )
        RETURNING id INTO release_id;
        -- Its main label, its only one (#857).
        INSERT INTO release_labels (release_id, position, label, catalogue_number)
        VALUES (release_id, 1, labels[label_index], catno);

        media := CASE WHEN random() < 0.8 THEN 1 WHEN random() < 0.75 THEN 2 ELSE 3 END;
        FOR m IN 1..media LOOP
            -- The last Medium of a set, sometimes titled.
            medium_title_id := NULL;
            IF m > 1 AND m = media AND random() < 0.5 THEN
                IF japanese THEN
                    w1 := pg_temp.pick(array_length(jp_medium_titles, 1));
                    INSERT INTO texts (original) VALUES (jp_medium_titles[w1])
                    RETURNING id INTO medium_title_id;
                    INSERT INTO text_variants (text_id, tag, value)
                    VALUES (medium_title_id, 'ja-Latn', jp_medium_romaji[w1]);
                ELSE
                    INSERT INTO texts (original)
                    VALUES (medium_titles[pg_temp.pick(array_length(medium_titles, 1))])
                    RETURNING id INTO medium_title_id;
                END IF;
            END IF;
            INSERT INTO media (release_id, position, title_id, format) VALUES (release_id, m, medium_title_id, 'cd')
            RETURNING id INTO medium_id;
            -- Two words each, like a Release title; a Japanese one with
            -- its romanisation. All of the Medium's at once.
            SELECT array_agg(pg_temp.pick(CASE WHEN japanese THEN array_length(jp_words, 1)
                                               ELSE array_length(song_words, 1) END)),
                   array_agg(pg_temp.pick(CASE WHEN japanese THEN array_length(jp_words, 1)
                                               ELSE array_length(song_words, 1) END))
            INTO picks1, picks2
            FROM generate_series(1, 4 + floor(random() * 9)::int);
            WITH titles AS (
                INSERT INTO texts (original)
                SELECT CASE WHEN japanese THEN jp_words[picks1[n]] || 'の' || jp_words[picks2[n]]
                            ELSE song_words[picks1[n]] || ' ' || song_words[picks2[n]] END
                FROM generate_series(1, array_length(picks1, 1)) n ORDER BY n
                RETURNING id
            ), numbered AS (
                SELECT id, row_number() OVER (ORDER BY id) AS n FROM titles
            ), variants AS (
                INSERT INTO text_variants (text_id, tag, value)
                SELECT id, 'ja-Latn', jp_romaji[picks1[n]] || ' no ' || jp_romaji[picks2[n]]
                FROM numbered WHERE japanese
            )
            INSERT INTO tracks (medium_id, position, number, title_id)
            SELECT medium_id, n, n::text, id FROM numbered;
            -- Now and then the lead Artist featuring another.
            FOR track_id IN
                SELECT t.id FROM tracks t WHERE t.medium_id = seed.medium_id AND random() < 0.06
            LOOP
                IF japanese THEN
                    guest := jp_artists[pg_temp.pick(array_length(jp_artists, 1))];
                ELSE
                    guest := western_artists[pg_temp.pick(array_length(western_artists, 1))];
                END IF;
                CONTINUE WHEN guest = lead;
                INSERT INTO artist_credits DEFAULT VALUES RETURNING id INTO track_credit_id;
                INSERT INTO artist_credit_entries (credit_id, position, artist_id, join_phrase)
                VALUES (track_credit_id, 0, lead, ' feat. '), (track_credit_id, 1, guest, '');
                UPDATE tracks SET artist_credit_id = track_credit_id WHERE tracks.id = track_id;
            END LOOP;
        END LOOP;

        -- Most Releases have one Copy, some two, a few none.
        copies := CASE WHEN random() < 0.04 THEN 0 WHEN random() < 0.12 THEN 2 ELSE 1 END;
        FOR c IN 1..copies LOOP
            INSERT INTO copies (collection_id, release_id, location_id, sleeve_condition, created_at)
            VALUES (
                collection_ids[pg_temp.pick(array_length(collection_ids, 1))],
                release_id,
                CASE WHEN random() < 0.85
                     THEN location_ids[pg_temp.pick(array_length(location_ids, 1))] END,
                CASE WHEN random() < 0.85 THEN sleeves[pg_temp.pick(array_length(sleeves, 1))] END,
                now() - make_interval(days => 3000 - r, hours => c)
            )
            RETURNING id INTO copy_id;
            INSERT INTO discs (copy_id, release_id, medium_id, media_condition)
            SELECT copy_id, release_id, md.id,
                   CASE WHEN random() < 0.9 THEN grades[pg_temp.pick(array_length(grades, 1))] END
            FROM media md WHERE md.release_id = seed.release_id;
        END LOOP;
    END LOOP;
END seed
$seed$;

ANALYZE;
