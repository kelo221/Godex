//! Serial, atomic saves off the UI thread. The desktop owns all writes.
use super::{Board, hash};
use futures::channel::oneshot;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct Key(pub String, pub String);
impl Key {
    pub fn new(workspace: &str, session: &str) -> Self {
        Self(workspace.into(), session.into())
    }
    fn path(&self, root: &Path) -> PathBuf {
        root.join(format!("{}.json", hash(&[&self.0, &self.1])))
    }
}

pub(super) fn load(root: &Path, key: &Key) -> io::Result<Board> {
    let file = match fs::File::open(key.path(root)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Board::default()),
        result => result?,
    };
    serde_json::from_reader(io::BufReader::new(file)).map_err(io::Error::from)
}

pub(super) fn save(root: &Path, key: &Key, board: &Board) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    {
        let mut writer = io::BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(&mut writer, board)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(key.path(root))?;
    Ok(())
}

type Job = (Key, Board, oneshot::Sender<io::Result<()>>);

pub(super) struct Writer {
    pub root: PathBuf,
    tx: Option<mpsc::Sender<Job>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Writer {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let path = root.clone();
        let handle = std::thread::Builder::new()
            .name("godex-checklist".into())
            .spawn(move || {
                for (key, board, reply) in rx {
                    let _ = reply.send(save(&path, &key, &board));
                }
            })?;
        Ok(Self {
            root,
            tx: Some(tx),
            handle: Some(handle),
        })
    }
    pub fn enqueue(&self, key: Key, board: Board) -> oneshot::Receiver<io::Result<()>> {
        let (tx, rx) = oneshot::channel();
        if let Some(writer) = &self.tx {
            let _ = writer.send((key, board, tx));
        }
        rx
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
