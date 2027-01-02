//! Knowledge packs: a knowledge base built once and shipped to every player,
//! so a new install has nothing to crawl or embed.
//!
//! A pack is one compressed file holding a knowledge base exactly as the app
//! stores it, with a description of itself under the `pack` key of its
//! `meta` table. Beside it go `manifest.json`, which repeats the description
//! with the file's size and hash so the app can decide whether to download
//! without opening the file, and `SHA256SUMS.txt`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::store::Store;
use super::version_key;

/// The layout of the knowledge base inside a pack. An app refuses a pack
/// with a higher number than its own and keeps what it has.
pub const SCHEMA_VERSION: u32 = 1;
/// File extension of a pack.
pub const EXTENSION: &str = "spectrepack";
/// The knowledge base's name inside the pack file.
const INNER: &str = "kb.sqlite";
/// Where the pack describes itself, in the knowledge base's `meta` table.
const META_KEY: &str = "pack";
/// The most a pack may unpack to. Far above any real pack; it only stops a
/// broken or hostile file from filling the disk.
const MAX_UNPACKED: u64 = 8 * 1024 * 1024 * 1024;
/// The player's own notes and files. They never leave the computer.
const PRIVATE_AUTHORITY: &str = "user";

/// What a pack says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    pub game: String,
    /// `<game version>.<build>`, such as `0.13.2.41`.
    pub version: String,
    /// The newest game version the pack's sources speak of, when any do.
    pub game_version: Option<String>,
    /// Counts up with each pack built for the same game version.
    pub build: u32,
    pub built_at: String,
    pub schema_version: u32,
    /// The model the vectors come from. An app set to another model
    /// re-embeds the pack after unpacking it.
    pub embedding_model: String,
    /// Changes whenever the content does (see [`Store::version`]).
    pub content: String,
    /// How many sources of each kind.
    pub sources: BTreeMap<String, i64>,
    pub passages: i64,
}

/// A pack's description with what is needed to download and check it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(flatten)]
    pub pack: PackInfo,
    pub file: String,
    pub size: u64,
    /// Lower-case hexadecimal.
    pub sha256: String,
}

/// What [`build`] wrote.
#[derive(Debug, Clone)]
pub struct Built {
    pub manifest: Manifest,
    pub pack_file: PathBuf,
    /// Sources left out because they are the player's own.
    pub left_out: usize,
}

/// Builds a pack from the knowledge base at `kb_file` into `out_dir`.
///
/// The knowledge base is copied first and never changed. The player's own
/// sources are left out of the copy. Refuses a knowledge base whose vectors
/// are missing or come from two models, because every player would have to
/// re-embed it.
pub fn build(kb_file: &Path, game: &str, build: u32, out_dir: &Path) -> Result<Built> {
    if !kb_file.is_file() {
        bail!("there is no knowledge base at {}", kb_file.display());
    }
    std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let copy = out_dir.join(format!(".{game}-{}.sqlite", uuid::Uuid::new_v4()));
    let result = build_from_copy(kb_file, game, build, out_dir, &copy);
    remove_database(&copy);
    result
}

fn build_from_copy(
    kb_file: &Path,
    game: &str,
    build: u32,
    out_dir: &Path,
    copy: &Path,
) -> Result<Built> {
    // A consistent copy, including what is still in the write-ahead log.
    {
        let source = Connection::open_with_flags(kb_file, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", kb_file.display()))?;
        source
            .execute("VACUUM INTO ?1", [copy.to_string_lossy().as_ref()])
            .context("copying the knowledge base")?;
    }

    let store = Store::open(copy)?;
    let embedding_model = match store.meta("embedding_model")? {
        Some(model) if !model.starts_with("reindexing:") => model,
        Some(_) => bail!("this knowledge base is part-way through a reindex; finish it with `spectre-kb reindex` first"),
        None => bail!("this knowledge base has no passages yet; run `spectre-kb sync` first"),
    };

    let mut left_out = 0;
    for source in store.list_sources()? {
        if source.authority == PRIVATE_AUTHORITY {
            store.remove_source(source.id)?;
            left_out += 1;
        }
    }

    let mut sources = BTreeMap::new();
    for source in store.list_sources()? {
        *sources.entry(source.kind).or_insert(0) += 1;
    }
    let stats = store.stats()?;
    if stats.chunks == 0 {
        bail!("nothing is left to pack once your own sources are left out");
    }
    let game_version = store
        .versioned_updates()?
        .into_iter()
        .filter_map(|source| source.game_version)
        .max_by_key(|version| version_key(version));
    let info = PackInfo {
        game: game.to_string(),
        version: format!("{}.{build}", game_version.as_deref().unwrap_or("0")),
        game_version,
        build,
        built_at: super::now(),
        schema_version: SCHEMA_VERSION,
        embedding_model,
        content: store.version()?,
        sources,
        passages: stats.chunks,
    };
    store.set_meta(META_KEY, &serde_json::to_string(&info)?)?;
    store.seal()?;
    drop(store);

    let file_name = format!("{game}-{}.{EXTENSION}", info.version);
    let pack_file = out_dir.join(&file_name);
    compress(copy, &pack_file)?;
    let (size, sha256) = size_and_hash(&pack_file)?;
    let manifest = Manifest {
        pack: info,
        file: file_name.clone(),
        size,
        sha256: sha256.clone(),
    };
    std::fs::write(
        out_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    std::fs::write(
        out_dir.join("SHA256SUMS.txt"),
        format!("{sha256}  {file_name}\n"),
    )?;
    Ok(Built {
        manifest,
        pack_file,
        left_out,
    })
}

fn compress(database: &Path, pack_file: &Path) -> Result<()> {
    let part = pack_file.with_extension(format!("{EXTENSION}.part"));
    let written = (|| -> Result<()> {
        let mut writer = zip::ZipWriter::new(File::create(&part)?);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        writer.start_file(INNER, options)?;
        io::copy(&mut File::open(database)?, &mut writer)?;
        writer.finish()?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&part);
        return Err(error.context(format!("writing {}", pack_file.display())));
    }
    std::fs::rename(&part, pack_file)
        .with_context(|| format!("writing {}", pack_file.display()))
}

/// Size and SHA-256 of a file.
pub fn size_and_hash(file: &Path) -> Result<(u64, String)> {
    let mut reader = File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let mut hasher = Sha256::new();
    let size = io::copy(&mut reader, &mut hasher)?;
    let hash = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((size, hash))
}

/// Unpacks `pack_file` to the knowledge base `to`, replacing what is there.
///
/// Nothing is replaced unless the pack is whole, is for `game`, is of a
/// layout this version understands and passes SQLite's own check. On any
/// error `to` is as it was.
pub fn unpack(pack_file: &Path, game: &str, to: &Path) -> Result<PackInfo> {
    let unpacking = to.with_extension(format!("unpacking-{}", uuid::Uuid::new_v4()));
    let result = (|| -> Result<PackInfo> {
        let file =
            File::open(pack_file).with_context(|| format!("opening {}", pack_file.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("this is not a knowledge pack")?;
        let mut inner = archive
            .by_name(INNER)
            .context("this is not a knowledge pack")?;
        if inner.size() > MAX_UNPACKED {
            bail!("the knowledge pack is larger than any real one");
        }
        let mut out = File::create(&unpacking)?;
        // The size above is the file's own claim, so the copy is capped too.
        let copied = io::copy(&mut inner.by_ref().take(MAX_UNPACKED + 1), &mut out)
            .context("the knowledge pack is damaged")?;
        if copied > MAX_UNPACKED {
            bail!("the knowledge pack is larger than any real one");
        }
        out.sync_all()?;
        drop(out);

        let info = read_info(&unpacking)?;
        if info.game != game {
            bail!("this knowledge pack is for '{}', not '{game}'", info.game);
        }
        if info.schema_version > SCHEMA_VERSION {
            bail!(
                "this knowledge pack needs a newer SPECTRE (pack layout {}, this version reads up to {SCHEMA_VERSION})",
                info.schema_version
            );
        }
        Ok(info)
    })();
    match result {
        Ok(info) => {
            // Left-overs of the knowledge base being replaced would be
            // replayed into the new file.
            remove_sidecars(to);
            std::fs::rename(&unpacking, to)
                .with_context(|| format!("replacing {}", to.display()))?;
            Ok(info)
        }
        Err(error) => {
            remove_database(&unpacking);
            Err(error)
        }
    }
}

/// The description inside an unpacked knowledge base, after checking that
/// the file is sound.
fn read_info(database: &Path) -> Result<PackInfo> {
    let conn = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("the knowledge pack is damaged")?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .context("the knowledge pack is damaged")?;
    if check != "ok" {
        bail!("the knowledge pack is damaged ({check})");
    }
    let stored: String = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [META_KEY], |row| {
            row.get(0)
        })
        .context("this knowledge base was not built as a pack")?;
    serde_json::from_str(&stored).context("the knowledge pack does not describe itself")
}

/// The pack a knowledge base came from, if it came from one.
pub fn installed(store: &Store) -> Result<Option<PackInfo>> {
    Ok(match store.meta(META_KEY)? {
        Some(stored) => serde_json::from_str(&stored).ok(),
        None => None,
    })
}

fn remove_sidecars(database: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

fn remove_database(database: &Path) {
    let _ = std::fs::remove_file(database);
    remove_sidecars(database);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kb::chunk::Chunk;
    use crate::kb::{Document, Section};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("spectre-pack-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn add(store: &Store, uri: &str, kind: &str, authority: &str, version: Option<&str>, text: &str) {
        let document = Document {
            uri: uri.into(),
            kind: kind.into(),
            title: uri.into(),
            authority: authority.into(),
            category: version.map(|_| "updates".into()),
            game_version: version.map(Into::into),
            sections: vec![Section {
                heading: "About".into(),
                text: text.into(),
            }],
            ..Default::default()
        };
        let chunk = Chunk {
            section: "About".into(),
            text: text.into(),
        };
        store
            .write_document(&document, uri, uri, "2026-12-31T00:00:00Z", &[(chunk, vec![1.0, 0.0])])
            .unwrap();
    }

    /// A knowledge base with a wiki page, two patch notes and one of the
    /// player's own notes.
    fn knowledge_base(dir: &Path) -> PathBuf {
        let file = dir.join("kb.sqlite");
        let store = Store::open(&file).unwrap();
        store.set_meta("embedding_model", "nomic-embed-text").unwrap();
        add(&store, "wiki:Spirit", "wiki", "wiki", None, "A Spirit is a common ghost.");
        add(&store, "steam:1", "steam_news", "official", Some("0.9.2"), "Patch nine two.");
        add(&store, "steam:2", "steam_news", "official", Some("0.13.1"), "Patch thirteen one.");
        add(&store, "note:1", "note", "user", None, "We always split up.");
        file
    }

    #[test]
    fn a_pack_unpacks_to_the_knowledge_base_it_was_built_from() {
        let dir = TempDir::new();
        let built = build(&knowledge_base(&dir.0), "phasmophobia", 7, &dir.0.join("out")).unwrap();

        assert_eq!(built.manifest.pack.version, "0.13.1.7");
        assert_eq!(built.manifest.file, "phasmophobia-0.13.1.7.spectrepack");
        assert_eq!(built.manifest.pack.embedding_model, "nomic-embed-text");
        assert_eq!(built.manifest.pack.passages, 3);
        assert_eq!(built.manifest.pack.sources["steam_news"], 2);
        assert_eq!(size_and_hash(&built.pack_file).unwrap(), (built.manifest.size, built.manifest.sha256.clone()));
        let written: Manifest =
            serde_json::from_str(&std::fs::read_to_string(dir.0.join("out/manifest.json")).unwrap()).unwrap();
        assert_eq!(written, built.manifest);

        let to = dir.0.join("installed.sqlite");
        let info = unpack(&built.pack_file, "phasmophobia", &to).unwrap();
        assert_eq!(info, built.manifest.pack);
        let store = Store::open(&to).unwrap();
        assert_eq!(installed(&store).unwrap(), Some(info));
        assert!(store.source_by_uri("wiki:Spirit").unwrap().is_some());
        // The keyword index came along and still matches its passages.
        assert_eq!(store.keyword_ranking("spirit", 5).unwrap().len(), 1);
    }

    #[test]
    fn the_players_own_sources_stay_out_of_a_pack() {
        let dir = TempDir::new();
        let kb = knowledge_base(&dir.0);
        let built = build(&kb, "phasmophobia", 1, &dir.0.join("out")).unwrap();
        assert_eq!(built.left_out, 1);

        let to = dir.0.join("installed.sqlite");
        unpack(&built.pack_file, "phasmophobia", &to).unwrap();
        let store = Store::open(&to).unwrap();
        assert!(store.source_by_uri("note:1").unwrap().is_none());
        assert!(store.keyword_ranking("split", 5).unwrap().is_empty());
        // The knowledge base it was built from still has the note.
        assert!(Store::open(&kb).unwrap().source_by_uri("note:1").unwrap().is_some());
    }

    #[test]
    fn a_pack_that_cannot_be_used_leaves_the_knowledge_base_alone() {
        let dir = TempDir::new();
        let built = build(&knowledge_base(&dir.0), "phasmophobia", 1, &dir.0.join("out")).unwrap();
        let to = dir.0.join("installed.sqlite");
        std::fs::write(&to, b"what was there").unwrap();
        let untouched = |why: &str| {
            assert_eq!(std::fs::read(&to).unwrap(), b"what was there", "{why}");
            let left: Vec<_> = std::fs::read_dir(&dir.0)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().contains("unpacking"))
                .collect();
            assert!(left.is_empty(), "{why}: nothing half unpacked is left");
        };

        let error = unpack(&built.pack_file, "another-game", &to).unwrap_err();
        assert!(error.to_string().contains("is for 'phasmophobia'"), "{error}");
        untouched("another game");

        let whole = std::fs::read(&built.pack_file).unwrap();
        let cut = dir.0.join("cut.spectrepack");
        std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
        assert!(unpack(&cut, "phasmophobia", &to).is_err());
        untouched("a truncated pack");

        let mut flipped = whole.clone();
        let middle = flipped.len() / 2;
        flipped[middle] ^= 0xff;
        let bad = dir.0.join("bad.spectrepack");
        std::fs::write(&bad, &flipped).unwrap();
        assert!(unpack(&bad, "phasmophobia", &to).is_err());
        untouched("a damaged pack");

        assert!(unpack(&dir.0.join("kb.sqlite"), "phasmophobia", &to).is_err());
        untouched("a file that is not a pack");
    }

    #[test]
    fn a_pack_of_a_newer_layout_is_refused() {
        let dir = TempDir::new();
        let kb = knowledge_base(&dir.0);
        let built = build(&kb, "phasmophobia", 1, &dir.0.join("out")).unwrap();
        // The same pack, saying it is of the next layout.
        let inside = dir.0.join("inside.sqlite");
        unpack(&built.pack_file, "phasmophobia", &inside).unwrap();
        let store = Store::open(&inside).unwrap();
        let mut info = installed(&store).unwrap().unwrap();
        info.schema_version = SCHEMA_VERSION + 1;
        store.set_meta(META_KEY, &serde_json::to_string(&info).unwrap()).unwrap();
        store.seal().unwrap();
        drop(store);
        let newer = dir.0.join("newer.spectrepack");
        compress(&inside, &newer).unwrap();

        let to = dir.0.join("installed.sqlite");
        let error = unpack(&newer, "phasmophobia", &to).unwrap_err();
        assert!(error.to_string().contains("needs a newer SPECTRE"), "{error}");
        assert!(!to.exists());
    }

    #[test]
    fn a_knowledge_base_mid_reindex_is_not_packed() {
        let dir = TempDir::new();
        let kb = knowledge_base(&dir.0);
        Store::open(&kb)
            .unwrap()
            .set_meta("embedding_model", "reindexing:another-model")
            .unwrap();
        let error = build(&kb, "phasmophobia", 1, &dir.0.join("out")).unwrap_err();
        assert!(error.to_string().contains("reindex"), "{error}");
        assert!(!dir.0.join("out").read_dir().unwrap().any(|_| true), "nothing is left behind");
    }
}
