//! First-run setup: is everything SPECTRE needs present, and fetching it if not.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::kb::store::Store;
use crate::kb::{IndexState, KnowledgeBase};
use crate::{game, identify};
use crate::ollama::Ollama;
use crate::paths;
use crate::process;
use crate::settings::Settings;

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub ollama_reachable: bool,
    pub chat_model_ready: bool,
    pub embedding_model_ready: bool,
    pub whisper_model_ready: bool,
    pub kb_sources: i64,
    pub kb_chunks: i64,
    /// The knowledge base was embedded with another model than the one in
    /// settings, or a move between models stopped part-way. Nothing can be
    /// searched until setup has re-embedded it.
    pub embedding_model_mismatch: bool,
    /// False when the wiki listed entities (ghosts) at its last sync that
    /// the knowledge base holds no facts for, so the identification table
    /// has rows missing. True when no listing was ever recorded: nothing is
    /// then known to be missing, and the next sync records one.
    pub wiki_complete: bool,
    /// The entities the wiki listed that have no stored facts.
    pub missing_entities: Vec<String>,
}

impl Status {
    pub fn ready(&self) -> bool {
        self.ollama_reachable
            && self.chat_model_ready
            && self.embedding_model_ready
            && self.whisper_model_ready
            && self.kb_chunks > 0
            && !self.embedding_model_mismatch
            && self.wiki_complete
    }
}

/// The entities the game's wiki listed that the knowledge base has no facts
/// for. Empty for a game with no identification table.
fn missing_entities(store: &Store, game: &str) -> Result<Vec<String>> {
    let identification = game::load_profile(game)
        .ok()
        .and_then(|profile| profile.identification);
    match identification {
        Some(identification) => identify::missing_entities(store, &identification),
        None => Ok(Vec::new()),
    }
}

pub async fn status(settings: &Settings) -> Result<Status> {
    let ollama = Ollama::new(&settings.ollama_url)?;
    let installed = ollama.installed_models().await.ok();
    let has = |model: &str| {
        let wanted = if model.contains(':') {
            model.to_string()
        } else {
            format!("{model}:latest")
        };
        installed
            .as_ref()
            .is_some_and(|models| models.iter().any(|have| *have == wanted))
    };
    let store = Store::open(&paths::kb_file(&settings.game)?)?;
    let stats = store.stats()?;
    let index = IndexState::of(stats.embedding_model.as_deref(), &settings.embedding_model);
    let missing_entities = missing_entities(&store, &settings.game)?;
    Ok(Status {
        ollama_reachable: installed.is_some(),
        chat_model_ready: has(&settings.chat_model),
        embedding_model_ready: has(&settings.embedding_model),
        whisper_model_ready: settings.whisper_model_path()?.is_file(),
        kb_sources: stats.sources,
        kb_chunks: stats.chunks,
        embedding_model_mismatch: index.needs_reindex(),
        wiki_complete: missing_entities.is_empty(),
        missing_entities,
    })
}

/// The Ollama release SPECTRE downloads for itself when the computer has
/// none: the program and its graphics libraries, with no installer.
const OLLAMA_ARCHIVE: &str =
    "https://github.com/ollama/ollama/releases/download/v0.40.26/ollama-windows-amd64.zip";
/// Size and SHA-256 of exactly that archive, from the release's own
/// `sha256sum.txt`. Whatever the address serves is unpacked and run only if
/// it matches. Both change together with the version in [`OLLAMA_ARCHIVE`].
const OLLAMA_ARCHIVE_SIZE: u64 = 1_812_044_673;
const OLLAMA_ARCHIVE_SHA256: &str =
    "29af00634c3e9122d0c48bc4973b96b5a1fd62ce359b0a25043c36c522bfc891";

/// How long a download may take to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a download may send nothing before it counts as stalled.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the unpacked Ollama folder is given to become movable. A virus
/// scanner holds freshly written programs open for a moment, and Windows
/// refuses to rename a folder while anything inside it is open.
const RENAME_PATIENCE: Duration = Duration::from_secs(15);
/// How long a started Ollama has to answer. A copy that was only just
/// unpacked can be slow the first time, while Windows scans it.
const START_DEADLINE: Duration = Duration::from_secs(60);

/// One download at a time in this process: a second setup run waits for the
/// first and then finds the file already there, instead of writing over it.
static DOWNLOADING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// One start of Ollama at a time, so two callers cannot both spawn it.
static STARTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn ollama_file_name() -> &'static str {
    if cfg!(windows) {
        "ollama.exe"
    } else {
        "ollama"
    }
}

/// Where Ollama is on this computer, if it is anywhere: SPECTRE's own copy,
/// a normal installation, or anything on the PATH.
pub fn ollama_program() -> Option<PathBuf> {
    let name = ollama_file_name();
    let mut places = Vec::new();
    if let Ok(own) = paths::ollama_dir() {
        places.push(own.join(name));
    }
    if let Some(local) = dirs::data_local_dir() {
        places.push(local.join("Programs").join("Ollama").join(name));
    }
    if let Some(path) = std::env::var_os("PATH") {
        places.extend(std::env::split_paths(&path).map(|dir| dir.join(name)));
    }
    places.into_iter().find(|place| place.is_file())
}

/// Makes sure Ollama is on this computer, downloading SPECTRE's own copy
/// when it is not. Nothing is installed system-wide: the copy lives in
/// SPECTRE's data folder and is only run by SPECTRE.
pub async fn ensure_ollama_installed(mut progress: impl FnMut(&str) + Send) -> Result<PathBuf> {
    let _one_at_a_time = DOWNLOADING.lock().await;
    if let Some(program) = ollama_program() {
        return Ok(program);
    }
    if !cfg!(all(windows, target_arch = "x86_64")) {
        bail!("Ollama is not installed. Install it from https://ollama.com and run setup again.");
    }
    download_ollama(&mut progress).await
}

/// What a finished download has to be before it is accepted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Expected {
    size: Option<u64>,
    /// Lower-case hexadecimal.
    sha256: Option<String>,
}

/// Downloads `url` into `part`, continuing from what an earlier attempt
/// left there, and accepts the result only when it is what was expected.
///
/// On return `part` is whole and checked. A stall or a dropped connection
/// is an error that leaves `part` for the next attempt to continue; a file
/// that fails the check is removed, so it is never continued or accepted.
/// `progress` is given the bytes on disk and the size of the whole file
/// (zero when the server does not say).
async fn download(
    url: &str,
    part: &Path,
    expected: &Expected,
    idle: Duration,
    what: &str,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<()> {
    let stalled = || {
        anyhow!(
            "downloading {what} stalled: nothing arrived for {} seconds. \
             Run setup again to continue where it stopped.",
            idle.as_secs().max(1)
        )
    };
    let mut have = match tokio::fs::metadata(part).await {
        Ok(found) => found.len(),
        Err(_) => 0,
    };
    if expected.size.is_some_and(|size| have > size) {
        // Longer than the whole file: not a piece of it. Starts over.
        have = 0;
    }
    let mut size = expected.size;
    // A part that already has every byte goes straight to the check.
    if have == 0 || expected.size != Some(have) {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        let mut request = client.get(url);
        if have > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let response = tokio::time::timeout(idle, request.send())
            .await
            .map_err(|_| stalled())?
            .with_context(|| format!("downloading {what}"))?;
        if have > 0 && response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            // The server has nothing after what is on disk. The check
            // below says whether that is the whole file.
            if *expected == Expected::default() {
                let _ = tokio::fs::remove_file(part).await;
                bail!("the partial download of {what} could not be continued. Run setup again.");
            }
        } else {
            let response = response
                .error_for_status()
                .with_context(|| format!("downloading {what} from {url}"))?;
            let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            if resumed {
                let from_here = response
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with(&format!("bytes {have}-")));
                if !from_here {
                    let _ = tokio::fs::remove_file(part).await;
                    bail!("the server continued {what} from the wrong place. Run setup again.");
                }
            } else {
                // The server sent the whole file again.
                have = 0;
            }
            let total = response.content_length().map(|rest| have + rest);
            size = size.or(total);
            let mut file = open_part(part, resumed).await?;
            let mut stream = response.bytes_stream();
            let shown = size.unwrap_or(0);
            progress(have, shown);
            loop {
                let chunk = match tokio::time::timeout(idle, stream.next()).await {
                    Err(_) => return Err(stalled()),
                    Ok(None) => break,
                    Ok(Some(chunk)) => chunk.with_context(|| format!("downloading {what}"))?,
                };
                file.write_all(&chunk).await?;
                have += chunk.len() as u64;
                progress(have, shown);
            }
            file.flush().await?;
        }
    }
    let (file, sha256, name) = (
        part.to_path_buf(),
        expected.sha256.clone(),
        what.to_string(),
    );
    tokio::task::spawn_blocking(move || verify(&file, size, sha256.as_deref(), &name))
        .await
        .context("checking the download")?
}

/// Opens the partial file for the one download writing it.
async fn open_part(part: &Path, resumed: bool) -> Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true);
    if resumed {
        options.append(true);
    } else {
        options.write(true).truncate(true);
    }
    // Readers only: a second program writing the same file (the command
    // line tool beside the app) is refused instead of interleaved.
    #[cfg(windows)]
    options.share_mode(1);
    options.open(part).await.with_context(|| {
        format!(
            "opening {} (is another SPECTRE setup downloading it?)",
            part.display()
        )
    })
}

/// Checks a downloaded file against its expected size and hash, and removes
/// it when it is not what was expected. A file that could not be read (a
/// virus scanner holding it, say) is left where it is: nothing says it is
/// wrong, and the next attempt checks it again.
fn verify(file: &Path, size: Option<u64>, sha256: Option<&str>, what: &str) -> Result<()> {
    // The outer error is a failed read, the inner one a file that was read
    // and is not the one expected.
    let check = || -> Result<Result<()>> {
        let found = std::fs::metadata(file)?.len();
        if let Some(size) = size {
            if found != size {
                return Ok(Err(anyhow!(
                    "the download of {what} is {found} bytes where {size} were expected"
                )));
            }
        }
        if let Some(wanted) = sha256 {
            let mut hasher = Sha256::new();
            std::io::copy(&mut std::fs::File::open(file)?, &mut hasher)?;
            let found: String = hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            if !found.eq_ignore_ascii_case(wanted) {
                return Ok(Err(anyhow!(
                    "the download of {what} is not the file that was published \
                     (SHA-256 {found}, expected {wanted})"
                )));
            }
        }
        Ok(Ok(()))
    };
    check()
        .with_context(|| format!("checking the download of {what}"))?
        .inspect_err(|_| {
            let _ = std::fs::remove_file(file);
        })
}

/// Renames a folder, trying again for up to `patience` while Windows
/// refuses because something inside is open.
fn rename_with_retry(from: &Path, to: &Path, patience: Duration) -> std::io::Result<()> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(100);
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            // Access denied or a sharing violation: the two ways Windows
            // says a file beneath the folder is in use.
            Err(err)
                if started.elapsed() < patience
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || err.raw_os_error() == Some(32)) =>
            {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(1));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Unpacks a checked archive beside its final place and renames it when
/// whole, so a copy that was interrupted halfway is never mistaken for a
/// working one. Nothing half-unpacked is left behind on failure.
fn unpack(archive: &Path, unpacking: &Path, home: &Path, patience: Duration) -> Result<()> {
    let attempt = || -> Result<()> {
        if unpacking.exists() {
            std::fs::remove_dir_all(unpacking)?;
        }
        std::fs::create_dir_all(unpacking)?;
        zip::ZipArchive::new(std::fs::File::open(archive)?)?.extract(unpacking)?;
        if home.exists() {
            std::fs::remove_dir_all(home)?;
        }
        rename_with_retry(unpacking, home, patience)
            .with_context(|| format!("moving Ollama to {}", home.display()))
    };
    attempt().inspect_err(|_| {
        let _ = std::fs::remove_dir_all(unpacking);
    })
}

/// Downloads and unpacks SPECTRE's own copy of Ollama.
async fn download_ollama(progress: &mut (impl FnMut(&str) + Send)) -> Result<PathBuf> {
    let data = paths::data_dir()?;
    let archive = data.join("ollama-download.zip.part");
    let unpacking = data.join("ollama.partial");
    let home = paths::ollama_dir()?;

    let expected = Expected {
        size: Some(OLLAMA_ARCHIVE_SIZE),
        sha256: Some(OLLAMA_ARCHIVE_SHA256.into()),
    };
    let mut last_percent = u64::MAX;
    download(
        OLLAMA_ARCHIVE,
        &archive,
        &expected,
        IDLE_TIMEOUT,
        "Ollama",
        &mut |received, total| {
            let percent = if total > 0 { received * 100 / total } else { 0 };
            if percent != last_percent {
                last_percent = percent;
                progress(&format!(
                    "Downloading Ollama: {percent}% of {:.1} GB",
                    total as f64 / 1e9
                ));
            }
        },
    )
    .await?;

    progress("Unpacking Ollama");
    let (from, into, to) = (archive.clone(), unpacking.clone(), home.clone());
    tokio::task::spawn_blocking(move || unpack(&from, &into, &to, RENAME_PATIENCE))
        .await
        .context("unpacking Ollama")??;
    let _ = tokio::fs::remove_file(&archive).await;

    let program = home.join(ollama_file_name());
    if !program.is_file() {
        bail!("the Ollama download did not contain {}", program.display());
    }
    Ok(program)
}

/// The `OLLAMA_HOST` value that makes `ollama serve` listen where
/// `ollama_url` points. Refuses any address that is not this computer:
/// SPECTRE cannot start a program elsewhere, and must not open its own copy
/// to the network.
fn serve_address(ollama_url: &str) -> Result<String> {
    let url = url::Url::parse(ollama_url)
        .with_context(|| format!("the Ollama address '{ollama_url}' is not a web address"))?;
    let host = match url.host() {
        Some(url::Host::Ipv4(ip)) if ip.is_loopback() => ip.to_string(),
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() => format!("[{ip}]"),
        // Named by number, so the server and the client cannot resolve the
        // name to different addresses.
        Some(url::Host::Domain(name)) if name.eq_ignore_ascii_case("localhost") => {
            "127.0.0.1".to_string()
        }
        _ => bail!(
            "nothing answers at {ollama_url}, and SPECTRE only starts Ollama on this computer. \
             Start Ollama at that address yourself, or change the address in settings."
        ),
    };
    let port = url
        .port_or_known_default()
        .with_context(|| format!("the Ollama address '{ollama_url}' has no port"))?;
    Ok(format!("{host}:{port}"))
}

/// A started Ollama that has not been handed to the caller yet. Dropping it
/// (a failed start, or the caller giving up on the wait) stops the process.
struct Starting(Option<Child>);

impl Starting {
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("held until handed over")
    }

    fn hand_over(mut self) -> Child {
        self.0.take().expect("held until handed over")
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// How a wait for a started Ollama ended, short of running out of time.
#[derive(Debug, PartialEq, Eq)]
enum Waited {
    Answering,
    /// The process ended by itself, with this status.
    Exited(String),
}

/// Waits until Ollama answers, its process has ended, or `deadline` has
/// passed, whichever is first. The deadline is wall-clock time: however
/// long each failed connection takes, the wait is no longer than that.
async fn wait_until_ready(
    ollama: &Ollama,
    child: &mut Child,
    deadline: Duration,
) -> Result<Waited> {
    let polling = async {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Waited::Exited(status.to_string()));
            }
            if ollama.installed_models().await.is_ok() {
                return Ok(Waited::Answering);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    match tokio::time::timeout(deadline, polling).await {
        Ok(waited) => waited,
        Err(_) if deadline == Duration::from_secs(60) => {
            bail!("started Ollama but it did not respond within a minute")
        }
        Err(_) => bail!(
            "started Ollama but it did not respond within {} seconds",
            deadline.as_secs()
        ),
    }
}

/// Starts `program serve` listening at `address` and waits for it to answer.
/// The process is tied to SPECTRE's own life before anything else happens.
async fn start_ollama(
    ollama: &Ollama,
    program: &Path,
    address: &str,
    deadline: Duration,
) -> Result<Option<Child>> {
    let mut command = std::process::Command::new(program);
    command
        .arg("serve")
        // Where SPECTRE will look for it, whatever the player's own
        // environment says.
        .env("OLLAMA_HOST", address)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut starting = Starting(Some(
        command
            .spawn()
            .with_context(|| format!("starting {}", program.display()))?,
    ));
    // From here the operating system ends it with SPECTRE on every exit
    // path, including a crash or an exit during the wait below. Without
    // that promise it is not left running.
    process::end_with_this_process(starting.child())
        .context("could not tie Ollama to SPECTRE, so it was not left running")?;
    match wait_until_ready(ollama, starting.child(), deadline).await? {
        // Ours answers only while ours is alive: if it has gone, the answer
        // came from an Ollama someone else started, which is not ours to stop.
        Waited::Answering if starting.child().try_wait()?.is_none() => {
            Ok(Some(starting.hand_over()))
        }
        Waited::Answering => Ok(None),
        Waited::Exited(_) if ollama.installed_models().await.is_ok() => Ok(None),
        Waited::Exited(status) => bail!("Ollama stopped as soon as it was started ({status})"),
    }
}

/// Starts `ollama serve` when nothing answers at the configured address.
///
/// Returns the child process if this call started one, so the caller can
/// stop it again on exit. Ollama that was already running is left alone.
/// Ollama has to be on the computer already; setup sees to that with
/// [`ensure_ollama_installed`].
///
/// The process started here cannot outlive SPECTRE: it ends with this
/// process however that happens, and is stopped at once if the caller
/// gives up before it is returned. It listens at the `ollama_url` in
/// settings, and is not started at all when that is another computer.
pub async fn ensure_ollama_running(ollama: &Ollama) -> Result<Option<Child>> {
    let _one_at_a_time = STARTING.lock().await;
    if ollama.installed_models().await.is_ok() {
        return Ok(None);
    }
    let address = serve_address(&Settings::load()?.ollama_url)?;
    let program = ollama_program().context(
        "Ollama is not on this computer yet. Open SPECTRE settings and run setup, which downloads it.",
    )?;
    start_ollama(ollama, &program, &address, START_DEADLINE).await
}

/// Pulls the chat and embedding models if Ollama does not have them, then
/// re-embeds the knowledge base if it was built with another embedding
/// model (see [`ensure_kb_index`]).
pub async fn ensure_ollama_models(
    settings: &Settings,
    mut progress: impl FnMut(&str) + Send,
) -> Result<()> {
    let ollama = Ollama::new(&settings.ollama_url)?;
    for model in [&settings.embedding_model, &settings.chat_model] {
        if ollama.has_model(model).await? {
            continue;
        }
        let mut last_percent = u64::MAX;
        ollama
            .pull(model, |status, completed, total| {
                let percent = if total > 0 {
                    completed * 100 / total
                } else {
                    0
                };
                if percent != last_percent {
                    last_percent = percent;
                    progress(&format!("Downloading {model}: {status} {percent}%"));
                }
            })
            .await?;
    }
    ensure_kb_index(settings, &mut progress).await?;
    Ok(())
}

/// Re-embeds the game's knowledge base when its vectors do not come from
/// the embedding model in settings: the model was changed, or an earlier
/// re-embedding stopped part-way. Returns whether anything had to be done.
pub async fn ensure_kb_index(
    settings: &Settings,
    mut progress: impl FnMut(&str) + Send,
) -> Result<bool> {
    let ollama = Ollama::new(&settings.ollama_url)?;
    let kb = KnowledgeBase::open(&settings.game, ollama, &settings.embedding_model)?;
    reembed_if_needed(&kb, &mut progress).await
}

async fn reembed_if_needed(
    kb: &KnowledgeBase,
    progress: &mut (impl FnMut(&str) + Send),
) -> Result<bool> {
    if !kb.index_state()?.needs_reindex() {
        return Ok(false);
    }
    let mut last_percent = usize::MAX;
    kb.reindex(|done, total| {
        let percent = if total > 0 { done * 100 / total } else { 100 };
        if percent != last_percent {
            last_percent = percent;
            progress(&format!("Re-embedding the knowledge base: {percent}%"));
        }
    })
    .await
    .context("re-embedding the knowledge base with the new embedding model")?;
    Ok(true)
}

/// Downloads the configured whisper.cpp model if it is not on disk yet.
pub async fn ensure_whisper_model(
    settings: &Settings,
    mut progress: impl FnMut(&str) + Send,
) -> Result<PathBuf> {
    let _one_at_a_time = DOWNLOADING.lock().await;
    download_whisper_model(
        &settings.whisper_model,
        settings.whisper_model_path()?,
        &mut progress,
    )
    .await
}

/// The size and SHA-256 the publisher states for the file at `url`.
///
/// Hugging Face answers with a redirect to where the bytes are, and names
/// the file's size and hash on that redirect. Whatever is missing or
/// unreadable is left out, and the download is then checked without it.
async fn published_checksum(url: &str) -> Expected {
    let request = async {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(30))
            .build()?;
        client.head(url).send().await
    };
    let Ok(response) = request.await else {
        return Expected::default();
    };
    let header = |name: &str| {
        let value = response.headers().get(name)?.to_str().ok()?;
        Some(value.trim().trim_matches('"').to_string())
    };
    Expected {
        size: header("x-linked-size").and_then(|size| size.parse().ok()),
        sha256: header("x-linked-etag")
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(|hash| hash.to_ascii_lowercase()),
    }
}

async fn download_whisper_model(
    name: &str,
    path: PathBuf,
    progress: &mut (impl FnMut(&str) + Send),
) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path);
    }
    let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin");
    let expected = published_checksum(&url).await;
    // Written under a temporary name and renamed only once its size and
    // hash have been checked, so an interrupted or damaged download is
    // never mistaken for a complete model.
    let partial = path.with_extension("bin.part");
    let mut last_percent = u64::MAX;
    download(
        &url,
        &partial,
        &expected,
        IDLE_TIMEOUT,
        &format!("whisper model '{name}'"),
        &mut |received, total| {
            let percent = if total > 0 { received * 100 / total } else { 0 };
            if percent != last_percent {
                last_percent = percent;
                progress(&format!("Downloading whisper model {name}: {percent}%"));
            }
        },
    )
    .await?;
    tokio::fs::rename(&partial, &path).await?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::kb::testing::{page, TempKb};

    /// Downloads the real Ollama archive (about 1.8 GB) into the folder
    /// named by `SPECTRE_DATA_DIR` and runs what was unpacked.
    /// Run with `cargo test -p spectre-core -- --ignored downloads_ollama`.
    #[test]
    #[ignore = "downloads about 1.8 GB"]
    fn downloads_ollama_and_runs_it() {
        assert!(
            std::env::var_os("SPECTRE_DATA_DIR").is_some(),
            "set SPECTRE_DATA_DIR to a scratch folder first"
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let program = runtime
            .block_on(download_ollama(&mut |line: &str| println!("{line}")))
            .unwrap();
        let output = std::process::Command::new(&program)
            .arg("--version")
            .output()
            .unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
        assert!(output.status.success());
        assert!(!paths::data_dir().unwrap().join("ollama.partial").exists());
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("spectre-setup-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One request as a stub server sees it.
    struct Request {
        /// The request line and headers, in lower case.
        head: String,
        body: Vec<u8>,
    }

    /// A web server on this computer that answers every request with
    /// `respond`. Returns its address. Nothing leaves the machine.
    fn stub_server(respond: impl Fn(&Request, &mut TcpStream) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let respond = Arc::new(respond);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let respond = respond.clone();
                std::thread::spawn(move || {
                    let mut raw = Vec::new();
                    let mut byte = [0u8; 1];
                    while !raw.ends_with(b"\r\n\r\n") {
                        if stream.read_exact(&mut byte).is_err() {
                            return;
                        }
                        raw.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&raw).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    let mut body = vec![0u8; length];
                    if stream.read_exact(&mut body).is_err() {
                        return;
                    }
                    respond(&Request { head, body }, &mut stream);
                });
            }
        });
        address
    }

    fn send(stream: &mut TcpStream, status: &str, headers: &[(&str, String)], body: &[u8]) {
        let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    /// File contents that differ along their length, so bytes put in the
    /// wrong place change the hash.
    fn contents(length: usize) -> Vec<u8> {
        (0..length).map(|at| (at * 7 % 251) as u8).collect()
    }

    fn sha256_of(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn expected_for(bytes: &[u8]) -> Expected {
        Expected {
            size: Some(bytes.len() as u64),
            sha256: Some(sha256_of(bytes)),
        }
    }

    /// Serves `file`, honouring a Range header, and notes each Range asked for.
    fn file_server(file: Vec<u8>, ranges: Arc<Mutex<Vec<Option<String>>>>) -> String {
        stub_server(move |request, stream| {
            let range = request
                .head
                .lines()
                .find_map(|line| line.strip_prefix("range:"))
                .map(|value| value.trim().to_string());
            ranges.lock().unwrap().push(range.clone());
            let from = range
                .as_deref()
                .and_then(|range| range.strip_prefix("bytes="))
                .and_then(|range| range.strip_suffix('-'))
                .and_then(|from| from.parse::<usize>().ok());
            match from {
                Some(from) if from >= file.len() => send(
                    stream,
                    "416 Range Not Satisfiable",
                    &[("Content-Length", "0".into())],
                    b"",
                ),
                Some(from) => send(
                    stream,
                    "206 Partial Content",
                    &[
                        ("Content-Length", (file.len() - from).to_string()),
                        (
                            "Content-Range",
                            format!("bytes {from}-{}/{}", file.len() - 1, file.len()),
                        ),
                    ],
                    &file[from..],
                ),
                None => send(
                    stream,
                    "200 OK",
                    &[("Content-Length", file.len().to_string())],
                    &file,
                ),
            }
        })
    }

    fn fetch(url: &str, part: &Path, expected: &Expected, idle: Duration) -> Result<()> {
        block_on(download(
            url,
            part,
            expected,
            idle,
            "the test file",
            &mut |_, _| {},
        ))
    }

    #[test]
    fn a_stalled_download_becomes_an_error_and_keeps_what_arrived() {
        let file = contents(1000);
        let sent = file[..600].to_vec();
        let url = stub_server(move |_, stream| {
            // Promises 1000 bytes, sends 600 and goes quiet.
            send(
                stream,
                "200 OK",
                &[("Content-Length", "1000".into())],
                &sent,
            );
            std::thread::sleep(Duration::from_secs(60));
        });
        let dir = TempDir::new();
        let part = dir.0.join("file.part");

        let started = Instant::now();
        let error = fetch(
            &url,
            &part,
            &expected_for(&file),
            Duration::from_millis(500),
        )
        .expect_err("a stall is an error");
        assert!(started.elapsed() < Duration::from_secs(20), "it gave up");
        assert!(error.to_string().contains("stalled"), "{error:#}");
        // What arrived stays, for the next attempt to continue from.
        assert_eq!(std::fs::read(&part).unwrap(), &file[..600]);
    }

    #[test]
    fn a_retry_continues_from_what_is_on_disk() {
        let file = contents(1000);
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let url = file_server(file.clone(), ranges.clone());
        let dir = TempDir::new();
        let part = dir.0.join("file.part");
        std::fs::write(&part, &file[..600]).unwrap();

        fetch(&url, &part, &expected_for(&file), Duration::from_secs(10)).unwrap();

        assert_eq!(*ranges.lock().unwrap(), [Some("bytes=600-".to_string())]);
        assert_eq!(std::fs::read(&part).unwrap(), file);
    }

    #[test]
    fn a_first_attempt_asks_for_the_whole_file() {
        let file = contents(1000);
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let url = file_server(file.clone(), ranges.clone());
        let dir = TempDir::new();
        let part = dir.0.join("file.part");

        fetch(&url, &part, &expected_for(&file), Duration::from_secs(10)).unwrap();

        assert_eq!(*ranges.lock().unwrap(), [None]);
        assert_eq!(std::fs::read(&part).unwrap(), file);
    }

    #[test]
    fn a_server_that_ignores_the_range_starts_the_file_over() {
        let file = contents(1000);
        let whole = file.clone();
        let url = stub_server(move |_, stream| {
            send(
                stream,
                "200 OK",
                &[("Content-Length", whole.len().to_string())],
                &whole,
            );
        });
        let dir = TempDir::new();
        let part = dir.0.join("file.part");
        std::fs::write(&part, &file[..600]).unwrap();

        fetch(&url, &part, &expected_for(&file), Duration::from_secs(10)).unwrap();

        assert_eq!(std::fs::read(&part).unwrap(), file);
    }

    #[test]
    fn a_whole_part_file_is_checked_without_downloading_again() {
        let file = contents(1000);
        let dir = TempDir::new();
        let part = dir.0.join("file.part");
        std::fs::write(&part, &file).unwrap();
        // Nothing listens here: any request would fail.
        fetch(
            "http://127.0.0.1:1/file",
            &part,
            &expected_for(&file),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(std::fs::read(&part).unwrap(), file);
    }

    #[test]
    fn a_download_with_the_wrong_hash_is_refused_and_removed() {
        let published = contents(1000);
        // The right length, the wrong bytes: what a swapped release asset,
        // or two runs writing over each other, would leave.
        let mut served = published.clone();
        served[500] ^= 0xff;
        let url = file_server(served, Arc::default());
        let dir = TempDir::new();
        let part = dir.0.join("file.part");

        let error = fetch(
            &url,
            &part,
            &expected_for(&published),
            Duration::from_secs(10),
        )
        .expect_err("the wrong bytes are refused");
        assert!(error.to_string().contains("SHA-256"), "{error:#}");
        assert!(!part.exists(), "nothing is left to be accepted later");
    }

    #[test]
    fn a_resumed_download_that_mixes_two_files_is_refused() {
        let published = contents(1000);
        let dir = TempDir::new();
        let part = dir.0.join("file.part");
        // The first 600 bytes on disk are not the published file's.
        std::fs::write(&part, vec![0u8; 600]).unwrap();
        let url = file_server(published.clone(), Arc::default());

        let error = fetch(
            &url,
            &part,
            &expected_for(&published),
            Duration::from_secs(10),
        )
        .expect_err("a mix is refused");
        assert!(error.to_string().contains("SHA-256"), "{error:#}");
        assert!(!part.exists());
    }

    #[test]
    fn a_download_of_the_wrong_size_is_refused_and_removed() {
        let published = contents(1000);
        // The server's file is shorter than the published one.
        let url = file_server(published[..600].to_vec(), Arc::default());
        let dir = TempDir::new();
        let part = dir.0.join("file.part");

        let error = fetch(
            &url,
            &part,
            &expected_for(&published),
            Duration::from_secs(10),
        )
        .expect_err("a short file is refused");
        assert!(error.to_string().contains("600 bytes"), "{error:#}");
        assert!(!part.exists());
    }

    /// A file that cannot be read just now is not a wrong file. Here it is
    /// held open the way a scanner might: others may delete it, not read it.
    #[cfg(windows)]
    #[test]
    fn a_download_that_cannot_be_read_is_kept() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        let file = contents(1000);
        let dir = TempDir::new();
        let part = dir.0.join("file.part");
        std::fs::write(&part, &file).unwrap();

        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_DELETE)
            .open(&part)
            .unwrap();
        let error = verify(&part, Some(1000), Some(&sha256_of(&file)), "the test file")
            .expect_err("it could not be read");
        assert!(error.to_string().contains("checking the download"), "{error:#}");
        drop(held);

        assert_eq!(std::fs::read(&part).unwrap(), file, "kept for the next attempt");
        verify(&part, Some(1000), Some(&sha256_of(&file)), "the test file").unwrap();
    }

    #[test]
    fn the_pinned_ollama_hash_is_a_sha256() {
        assert_eq!(OLLAMA_ARCHIVE_SHA256.len(), 64);
        assert!(OLLAMA_ARCHIVE_SHA256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        assert!(OLLAMA_ARCHIVE.contains("/v0.40.26/"), "pinned together");
    }

    #[test]
    fn the_published_checksum_is_read_from_the_redirect() {
        let hash = sha256_of(b"model");
        let quoted = format!("\"{hash}\"");
        let url = stub_server(move |request, stream| {
            assert!(request.head.starts_with("head "), "{}", request.head);
            send(
                stream,
                "302 Found",
                &[
                    ("Location", "http://127.0.0.1:1/elsewhere".into()),
                    ("X-Linked-Size", "147964211".into()),
                    ("X-Linked-ETag", quoted.clone()),
                    ("Content-Length", "0".into()),
                ],
                b"",
            );
        });
        assert_eq!(
            block_on(published_checksum(&url)),
            Expected {
                size: Some(147_964_211),
                sha256: Some(hash),
            }
        );
        // An address that states nothing is checked by size alone.
        let plain = stub_server(|_, stream| {
            send(stream, "200 OK", &[("Content-Length", "0".into())], b"");
        });
        assert_eq!(block_on(published_checksum(&plain)), Expected::default());
    }

    #[test]
    fn unpacking_failure_leaves_nothing_half_unpacked() {
        let dir = TempDir::new();
        let archive = dir.0.join("archive.zip.part");
        std::fs::write(&archive, b"not a zip archive").unwrap();
        let unpacking = dir.0.join("ollama.partial");
        let home = dir.0.join("ollama");
        assert!(unpack(&archive, &unpacking, &home, Duration::ZERO).is_err());
        assert!(!unpacking.exists());
        assert!(!home.exists());
    }

    /// What a virus scanner does to a freshly unpacked program: holds it
    /// open for a moment, during which Windows refuses to move its folder.
    #[cfg(windows)]
    #[test]
    fn the_final_rename_waits_for_a_file_held_open() {
        let dir = TempDir::new();
        let from = dir.0.join("ollama.partial");
        let to = dir.0.join("ollama");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("ollama.exe"), b"program").unwrap();

        let held = std::fs::File::open(from.join("ollama.exe")).unwrap();
        assert!(
            std::fs::rename(&from, &to).is_err(),
            "one attempt fails while the file is open"
        );
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            drop(held);
        });
        rename_with_retry(&from, &to, Duration::from_secs(10)).unwrap();
        scanner.join().unwrap();
        assert!(to.join("ollama.exe").is_file());

        // And it does not wait for ever.
        let held = std::fs::File::open(to.join("ollama.exe")).unwrap();
        assert!(rename_with_retry(&to, &from, Duration::from_millis(300)).is_err());
        drop(held);
    }

    #[test]
    fn ollama_is_served_where_the_setting_points() {
        assert_eq!(
            serve_address("http://127.0.0.1:11434").unwrap(),
            "127.0.0.1:11434"
        );
        assert_eq!(
            serve_address("http://localhost:11500/").unwrap(),
            "127.0.0.1:11500"
        );
        assert_eq!(serve_address("http://[::1]:11434").unwrap(), "[::1]:11434");
        // No port in the address means the client uses the scheme's own.
        assert_eq!(serve_address("http://127.0.0.1").unwrap(), "127.0.0.1:80");
    }

    #[test]
    fn ollama_is_not_started_for_an_address_on_another_computer() {
        for elsewhere in [
            "http://192.168.1.20:11434",
            "http://0.0.0.0:11434",
            "http://ollama.example:11434",
            "http://[2001:db8::1]:11434",
        ] {
            let error = serve_address(elsewhere).expect_err(elsewhere);
            assert!(
                error
                    .to_string()
                    .contains("only starts Ollama on this computer"),
                "{error:#}"
            );
        }
        assert!(serve_address("not an address").is_err());
    }

    /// A harmless program that keeps running, standing in for an Ollama
    /// that never answers. Never the real one.
    fn idle_program() -> std::process::Command {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            command
        };
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command
    }

    /// An address on this computer that refuses connections.
    fn nothing_listening() -> Ollama {
        Ollama::new("http://127.0.0.1:1").unwrap()
    }

    #[test]
    fn the_wait_for_ollama_ends_at_its_deadline() {
        let mut child = Starting(Some(idle_program().spawn().unwrap()));
        let started = Instant::now();
        let error = block_on(wait_until_ready(
            &nothing_listening(),
            child.child(),
            Duration::from_secs(2),
        ))
        .expect_err("nothing answers");
        // Each refused connection takes about two seconds on Windows; the
        // old count of 240 polls made a two-second wait take minutes.
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{:?}",
            started.elapsed()
        );
        assert!(error.to_string().contains("within 2 seconds"), "{error:#}");
    }

    #[test]
    fn the_wait_for_ollama_ends_when_its_process_has_gone() {
        let mut command = idle_program();
        // Asks for something impossible, so it exits at once.
        if cfg!(windows) {
            command.args(["-n", "0"]);
        } else {
            command.arg("not-a-number");
        }
        let mut child = Starting(Some(command.spawn().unwrap()));
        let started = Instant::now();
        let waited = block_on(wait_until_ready(
            &nothing_listening(),
            child.child(),
            Duration::from_secs(60),
        ))
        .unwrap();
        assert!(matches!(waited, Waited::Exited(_)), "{waited:?}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn giving_up_on_a_start_stops_the_process() {
        let child = idle_program().spawn().unwrap();
        let pid = sysinfo::Pid::from_u32(child.id());
        let running = || {
            let mut system = sysinfo::System::new();
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::All,
                true,
                sysinfo::ProcessRefreshKind::nothing(),
            );
            system.process(pid).is_some()
        };
        assert!(running());
        // What an abandoned wait does: the guard is dropped with the
        // process still in it.
        drop(Starting(Some(child)));
        assert!(!running(), "the abandoned process was stopped");
    }

    #[test]
    fn setup_is_not_ready_while_the_embedding_model_is_mismatched() {
        let ready = Status {
            ollama_reachable: true,
            chat_model_ready: true,
            embedding_model_ready: true,
            whisper_model_ready: true,
            kb_sources: 1,
            kb_chunks: 1,
            embedding_model_mismatch: false,
            wiki_complete: true,
            missing_entities: Vec::new(),
        };
        assert!(ready.ready());
        assert!(!Status {
            embedding_model_mismatch: true,
            ..ready.clone()
        }
        .ready());
        assert!(!Status {
            wiki_complete: false,
            missing_entities: vec!["Onryo".into()],
            ..ready
        }
        .ready());
    }

    #[test]
    fn setup_reports_the_ghosts_the_wiki_listed_and_the_import_lacks() {
        use crate::ingest::mediawiki::ENTITY_TRAITS;
        use crate::kb::Fact;
        const WIKI: &str = "https://wiki/api.php";
        let kb = TempKb::new("model-a");
        let mut wraith = page("https://wiki/Wraith", "Wraith", "A Wraith leaves no footprints.");
        wraith.origin = Some(WIKI.into());
        wraith.facts = vec![Fact {
            kind: ENTITY_TRAITS.into(),
            subject: "Wraith".into(),
            value: r#"["EMF Level 5"]"#.into(),
        }];
        kb.seed(&wraith);
        // A knowledge base that never recorded a listing: nothing is known
        // to be missing, so a working install stays ready.
        assert!(missing_entities(&kb.store, "phasmophobia").unwrap().is_empty());

        // "Ghost" is in the wiki's category and is not a ghost.
        let listed = ["Ghost", "Onryo", "Shade", "Wraith"].map(String::from);
        kb.store
            .set_listed_entities(WIKI, ENTITY_TRAITS, &listed, "2026-01-01T00:00:00Z")
            .unwrap();
        assert_eq!(
            missing_entities(&kb.store, "phasmophobia").unwrap(),
            ["Onryo", "Shade"]
        );

        kb.store
            .set_listed_entities(WIKI, ENTITY_TRAITS, &listed[..1], "2026-01-02T00:00:00Z")
            .unwrap();
        kb.store
            .set_listed_entities(WIKI, ENTITY_TRAITS, &listed[3..], "2026-01-02T00:00:00Z")
            .unwrap();
        assert!(missing_entities(&kb.store, "phasmophobia").unwrap().is_empty());
    }

    /// Stands in for Ollama's embedding endpoint: one made-up vector per
    /// input. Counts the requests it gets.
    fn embedding_server(requests: Arc<Mutex<usize>>) -> String {
        stub_server(move |request, stream| {
            *requests.lock().unwrap() += 1;
            let asked: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let inputs = asked["input"].as_array().map_or(0, Vec::len);
            let body =
                serde_json::json!({ "embeddings": vec![vec![0.0f32, 1.0]; inputs] }).to_string();
            send(
                stream,
                "200 OK",
                &[
                    ("Content-Type", "application/json".into()),
                    ("Content-Length", body.len().to_string()),
                ],
                body.as_bytes(),
            );
        })
    }

    #[test]
    fn setup_re_embeds_a_knowledge_base_built_with_another_model() {
        let requests = Arc::new(Mutex::new(0));
        let kb = TempKb::with_ollama("model-b", &embedding_server(requests.clone()));
        kb.seed(&page("https://wiki/A", "A", "Some text."));
        kb.store.set_meta("embedding_model", "model-a").unwrap();
        let mut lines = Vec::new();

        let done = block_on(reembed_if_needed(&kb, &mut |line: &str| {
            lines.push(line.to_string())
        }))
        .unwrap();

        assert!(done);
        assert_eq!(kb.index_state().unwrap(), IndexState::Current);
        assert_eq!(
            kb.store.meta("embedding_model").unwrap().as_deref(),
            Some("model-b")
        );
        assert_eq!(lines, ["Re-embedding the knowledge base: 100%"]);

        // Nothing to do the second time, and Ollama is not asked.
        let before = *requests.lock().unwrap();
        assert!(!block_on(reembed_if_needed(&kb, &mut |_: &str| {})).unwrap());
        assert_eq!(*requests.lock().unwrap(), before);
    }

    #[test]
    fn setup_finishes_an_interrupted_reindex() {
        let kb = TempKb::with_ollama("model-b", &embedding_server(Arc::default()));
        kb.seed(&page("https://wiki/A", "A", "Some text."));
        kb.store
            .set_meta("embedding_model", "reindexing:model-b")
            .unwrap();
        assert!(block_on(kb.search("anything", 3, None)).is_err());

        assert!(block_on(reembed_if_needed(&kb, &mut |_: &str| {})).unwrap());

        assert_eq!(
            kb.store.meta("embedding_model").unwrap().as_deref(),
            Some("model-b")
        );
        block_on(kb.search("anything", 3, None)).unwrap();
    }
}
