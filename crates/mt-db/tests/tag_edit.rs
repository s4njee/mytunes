use std::fs;
use std::path::Path;

use gen_fixtures::{sine, wav_bytes};
use lofty::file::TaggedFileExt;
use lofty::tag::items::popularimeter::{Popularimeter, StarRating};
use lofty::tag::{Accessor, ItemKey, ItemValue, Tag, TagExt, TagItem, TagType};
use mt_db::{
    EditTrackError, TrackOptionEdits, edit_track_info, edit_track_tags, open_desktop,
    scan_library_folder, track_info,
};
use mt_meta::read_metadata;
use mt_meta::tag_write::{TagEdit, TagEdits, TagWriteError};
use mt_types::TrackId;
use rusqlite::Connection;

fn import_tone(dir: &Path) -> (Connection, std::path::PathBuf, TrackId) {
    let path = dir.join("song.wav");
    fs::write(&path, wav_bytes(&sine(44_100, 16, &[440.0], 0.1, 0.5))).expect("write fixture WAV");
    let mut tag = Tag::new(TagType::Id3v2);
    tag.set_title("Original".into());
    tag.set_artist("Original artist".into());
    tag.set_comment("Keep this comment".into());
    tag.insert_text(ItemKey::Composer, "Keep this composer".into());
    tag.push(TagItem::new(
        ItemKey::Popularimeter,
        ItemValue::Text(Popularimeter::musicbee(StarRating::Two, 14).to_string()),
    ));
    tag.save_to_path(&path, Default::default())
        .expect("write fixture ID3");
    let mut db = open_desktop(dir.join("library.sqlite")).expect("open fresh library");
    scan_library_folder(&mut db, dir, |_| {}).expect("import fixture");
    let id = db
        .query_row("SELECT id FROM tracks", [], |row| row.get::<_, String>(0))
        .expect("find imported track");
    (db, path, TrackId(id))
}

fn rename() -> TagEdits {
    TagEdits {
        title: TagEdit::Set("Edited".into()),
        ..TagEdits::default()
    }
}

#[test]
fn the_latest_explicit_cover_is_shared_by_the_album() {
    let dir = tempfile::tempdir().unwrap();
    let (mut db, first_path, first) = import_tone(dir.path());
    let second_path = dir.path().join("z-second.wav");
    fs::write(
        &second_path,
        wav_bytes(&sine(44_100, 16, &[220.0], 0.1, 0.5)),
    )
    .unwrap();
    scan_library_folder(&mut db, dir.path(), |_| {}).unwrap();
    let second_path = second_path.canonicalize().unwrap();
    let second = TrackId(
        db.query_row(
            "SELECT id FROM tracks WHERE file_path = ?1",
            [second_path.to_str()],
            |row| row.get(0),
        )
        .unwrap(),
    );
    for (id, color) in [(&first, [255, 0, 0]), (&second, [0, 0, 255])] {
        let cover = image::RgbImage::from_pixel(20, 20, image::Rgb(color));
        let mut bytes = std::io::Cursor::new(Vec::new());
        cover.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        edit_track_tags(
            &mut db,
            id,
            &TagEdits {
                album: TagEdit::Set("Tour".into()),
                album_artist: TagEdit::Set("Band".into()),
                front_cover: TagEdit::Set(bytes.into_inner()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let cover_id = |db: &Connection, id: &TrackId| -> String {
        db.query_row(
            "SELECT artwork_id FROM tracks WHERE id = ?1",
            [&id.0],
            |row| row.get(0),
        )
        .unwrap()
    };
    let first_image = track_info(&db, &first)
        .unwrap()
        .unwrap()
        .artwork_id
        .unwrap();
    let second_image = track_info(&db, &second)
        .unwrap()
        .unwrap()
        .artwork_id
        .unwrap();
    assert_ne!(first_image, second_image);
    assert_eq!(cover_id(&db, &first), second_image);
    assert_eq!(cover_id(&db, &second), second_image);

    edit_track_tags(&mut db, &first, &rename()).unwrap();
    // Force a fresh tag read to check that reimporting keeps the chosen cover.
    db.execute(
        "UPDATE tracks SET file_mtime_ns = 0 WHERE id = ?1",
        [&first.0],
    )
    .unwrap();
    assert!(first_path.is_file());
    scan_library_folder(&mut db, dir.path(), |_| {}).unwrap();
    assert_eq!(cover_id(&db, &first), second_image);
    assert_eq!(cover_id(&db, &second), second_image);
}

#[test]
fn locate_reconnects_exact_moved_files_and_searches_the_same_folder() {
    use mt_db::recover::{RecoverError, locate_neighbors, locate_track};
    let dir = tempfile::tempdir().expect("fixture directory");
    let (mut db, first, id) = import_tone(dir.path());
    let second = dir.path().join("neighbor.wav");
    fs::write(&second, wav_bytes(&sine(44_100, 16, &[220.0], 0.1, 0.5))).expect("write neighbor");
    scan_library_folder(&mut db, dir.path(), |_| {}).expect("import neighbor");
    let moved = dir.path().join("Moved");
    fs::create_dir(&moved).expect("create destination");
    let relocated = moved.join("different-name.wav");
    let neighbor = moved.join("also-renamed.wav");
    fs::rename(&first, &relocated).expect("move first");
    fs::rename(&second, &neighbor).expect("move neighbor");
    assert!(matches!(
        locate_track(&mut db, &id, &neighbor),
        Err(RecoverError::Different)
    ));
    locate_track(&mut db, &id, &relocated).expect("locate original bytes");
    assert_eq!(
        locate_neighbors(&mut db, &id).expect("find neighboring bytes"),
        1
    );
    assert_eq!(
        locate_neighbors(&mut db, &id).expect("nothing else to recover"),
        0
    );
    let relocated = relocated.canonicalize().expect("canonical relocated path");
    let neighbor = neighbor.canonicalize().expect("canonical neighboring path");
    let repaired: u32 = db.query_row("SELECT count(*) FROM tracks WHERE missing = 0 AND file_rev = 1 AND file_path IN (?1, ?2)", (relocated.to_str(), neighbor.to_str()), |row| row.get(0)).expect("new paths and unchanged revisions");
    assert_eq!(repaired, 2);
}

#[test]
fn organized_import_and_edit_move_only_the_copy_and_keep_the_revision() {
    use mt_db::{ManagedMedia, edit_track_info_in_media, import_library_paths};
    let dir = tempfile::tempdir().expect("fixture directory");
    let original_dir = dir.path().join("Originals");
    fs::create_dir(&original_dir).expect("source folder");
    let (mut original_db, source, original_id) = import_tone(&original_dir);
    edit_track_tags(
        &mut original_db,
        &original_id,
        &TagEdits {
            album_artist: TagEdit::Set("CON".into()),
            album: TagEdit::Set("Tour: Live".into()),
            disc_number: TagEdit::Set(2),
            track_number: TagEdit::Set(3),
            ..Default::default()
        },
    )
    .expect("prepare the source tags");
    let original = fs::read(&source).expect("source bytes");
    let root = dir.path().join("MyTunes Media");
    let policy = ManagedMedia {
        folder: &root,
        copy_files: true,
        organize: true,
    };
    let mut db = open_desktop(dir.path().join("organized.sqlite")).expect("managed library");
    let report = import_library_paths(&mut db, std::slice::from_ref(&source), &policy, |_| {})
        .expect("import with copy");
    assert_eq!(report.read, 1);
    let (id, old): (String, String) = db
        .query_row("SELECT id, file_path FROM tracks", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .expect("managed copy");
    assert!(Path::new(&old).ends_with("_CON/Tour_ Live/2-03 Original.wav"));
    edit_track_info_in_media(
        &mut db,
        &TrackId(id.clone()),
        &TagEdits {
            title: TagEdit::Set("A new name".into()),
            album: TagEdit::Set("Second Tour".into()),
            ..Default::default()
        },
        TrackOptionEdits::default(),
        Some(&root),
    )
    .expect("organize edited copy");
    let (new, rev): (String, i64) = db
        .query_row(
            "SELECT file_path, file_rev FROM tracks WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("organized row");
    assert_eq!(rev, 1);
    assert!(!Path::new(&old).exists());
    assert!(Path::new(&new).ends_with("_CON/Second Tour/2-03 A new name.wav"));
    assert_eq!(
        read_metadata(Path::new(&new)).expect("copied tags").title,
        "A new name"
    );
    assert_eq!(fs::read(&source).expect("original remains"), original);
    let report =
        import_library_paths(&mut db, &[source], &policy, |_| {}).expect("reimport the original");
    assert_eq!(report.read, 0);
}

#[test]
fn get_info_preserves_unedited_options_and_writes_only_requested_tags() {
    let dir = tempfile::tempdir().unwrap();
    let (mut db, path, id) = import_tone(dir.path());
    let original = track_info(&db, &id).unwrap().unwrap();
    assert_eq!(original.sample_rate_hz, Some(44_100));
    assert_eq!(original.tags.title.as_deref(), Some("Original"));
    assert_eq!(
        original.tags.composer.as_deref(),
        Some("Keep this composer")
    );
    assert!(!original.remember_position);
    assert!(!original.skip_when_shuffling);

    let original_bytes = fs::read(&path).unwrap();
    edit_track_info(
        &mut db,
        &id,
        &TagEdits::default(),
        TrackOptionEdits {
            remember_position: Some(true),
            skip_when_shuffling: Some(true),
        },
    )
    .unwrap();
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
    db.execute(
        "UPDATE tracks SET resume_position_ms = 75 WHERE id = ?1",
        [&id.0],
    )
    .unwrap();
    edit_track_info(
        &mut db,
        &id,
        &TagEdits {
            composer: TagEdit::Set("New composer".into()),
            sort_title: TagEdit::Set("Edited sorting name".into()),
            ..TagEdits::default()
        },
        TrackOptionEdits {
            remember_position: Some(false),
            skip_when_shuffling: None,
        },
    )
    .unwrap();
    let file = read_metadata(&path).unwrap();
    assert_eq!(file.composer.as_deref(), Some("New composer"));
    assert_eq!(file.sort_title.as_deref(), Some("Edited sorting name"));
    let info = track_info(&db, &id).unwrap().unwrap();
    assert_eq!(info.tags.title, original.tags.title);
    assert_eq!(info.tags.artist, original.tags.artist);
    assert_eq!(info.tags.composer, file.composer);
    assert_eq!(info.tags.sort_title, file.sort_title);
    assert!(info.skip_when_shuffling);
    assert!(!info.remember_position);
    let (rev, resume): (i64, i64) = db
        .query_row(
            "SELECT file_rev, resume_position_ms FROM tracks WHERE id = ?1",
            [&id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rev, resume), (1, 0));
}

#[test]
fn saves_tags_and_fingerprint_without_changing_track_identity_or_revision() {
    let dir = tempfile::tempdir().unwrap();
    let (mut db, path, id) = import_tone(dir.path());
    db.execute("UPDATE tracks SET play_count = 6 WHERE id = ?1", [&id.0])
        .unwrap();
    let cover = {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(20, 30)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let edits = TagEdits {
        artist: TagEdit::Clear,
        front_cover: TagEdit::Set(cover.clone()),
        rating: TagEdit::Set(80),
        ..rename()
    };
    edit_track_tags(&mut db, &id, &edits).unwrap();
    let on_disk = read_metadata(&path).unwrap();
    assert_eq!(on_disk.title, "Edited");
    assert_eq!(on_disk.artist, None);
    assert_eq!(on_disk.composer.as_deref(), Some("Keep this composer"));
    let tags = lofty::read_from_path(&path).unwrap();
    let primary = tags.primary_tag().unwrap();
    assert_eq!(primary.comment().as_deref(), Some("Keep this comment"));
    let ratings = primary.ratings().collect::<Vec<_>>();
    assert!(
        ratings
            .iter()
            .any(|rate| rate.email() == "MyTunes" && rate.rating() == StarRating::Four)
    );
    assert!(
        ratings
            .iter()
            .any(|rate| rate.email() == "MusicBee" && rate.play_counter == 14)
    );
    assert_eq!(primary.pictures()[0].data(), cover.as_slice());

    let actual = db.query_row(
        "SELECT id, title, artist, rating, file_rev, play_count, artwork_id IS NOT NULL, size_bytes
         FROM tracks",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?, row.get::<_, bool>(6)?, row.get::<_, i64>(7)?)),
    ).unwrap();
    assert_eq!(
        actual,
        (
            id.0.clone(),
            "Edited".into(),
            None,
            80,
            1,
            6,
            true,
            fs::metadata(&path).unwrap().len() as i64
        )
    );
    let report = scan_library_folder(&mut db, dir.path(), |_| {}).unwrap();
    assert_eq!((report.read, report.unchanged), (0, 1));

    let clear = TagEdits {
        title: TagEdit::Clear,
        rating: TagEdit::Clear,
        front_cover: TagEdit::Clear,
        ..TagEdits::default()
    };
    edit_track_tags(&mut db, &id, &clear).unwrap();
    assert_eq!(read_metadata(&path).unwrap().title, "song");
    let cleared = db
        .query_row(
            "SELECT title, rating, artwork_id, file_rev FROM tracks WHERE id = ?",
            [&id.0],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(cleared, ("song".into(), 0, None, 1));
}

#[test]
fn read_only_and_stale_sources_leave_the_library_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (mut db, path, id) = import_tone(dir.path());
    let original = fs::read(&path).unwrap();
    let saved = fs::metadata(&path).unwrap().permissions();
    let mut readonly = saved.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let result = edit_track_tags(&mut db, &id, &rename());
    fs::set_permissions(&path, saved).unwrap();
    assert!(matches!(
        result,
        Err(EditTrackError::File(TagWriteError::ReadOnly))
    ));
    assert_eq!(fs::read(&path).unwrap(), original);

    let new_audio = wav_bytes(&sine(44_100, 16, &[880.0], 0.3, 0.5));
    fs::write(&path, &new_audio).unwrap();
    assert!(matches!(
        edit_track_tags(&mut db, &id, &rename()),
        Err(EditTrackError::File(TagWriteError::Changed))
    ));
    assert_eq!(fs::read(&path).unwrap(), new_audio);
    let original_title: String = db
        .query_row("SELECT title FROM tracks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(original_title, "Original");
}

#[test]
fn restores_original_bytes_and_fingerprint_when_sqlite_commit_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (mut db, path, id) = import_tone(dir.path());
    let original = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    db.execute_batch(
        "CREATE TABLE parent (id INTEGER PRIMARY KEY);
         CREATE TABLE child (id INTEGER REFERENCES parent DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_title_edit AFTER UPDATE OF title ON tracks
         WHEN new.title <> old.title
         BEGIN INSERT INTO child VALUES (42); END;",
    )
    .unwrap();

    assert!(matches!(
        edit_track_tags(&mut db, &id, &rename()),
        Err(EditTrackError::Database(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    let title: String = db
        .query_row("SELECT title FROM tracks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(title, "Original");
    assert_eq!(
        scan_library_folder(&mut db, dir.path(), |_| {})
            .unwrap()
            .unchanged,
        1
    );
}
