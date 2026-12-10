//! The game's files, read from a StarCraft: Brood War 1.16.1 install: the patch and
//! data archives in the order the game searches them, then the CD archives (music).

use crate::mpq::Mpq;
use std::io;
use std::path::Path;

pub struct Storage {
    archives: Vec<Mpq>,
    /// The install directory, for files kept outside the archives (None in the browser).
    dir: Option<std::path::PathBuf>,
}

/// Archives by priority; the later two are the CD images (optional).
const ARCHIVES: [&str; 5] = ["Patch_rt.mpq", "BrooDat.mpq", "StarDat.mpq", "BroodWar.mpq", "Starcraft.mpq"];

impl Storage {
    pub fn open(dir: &Path) -> io::Result<Storage> {
        crate::storm::load(&std::fs::read(dir.join("storm.dll"))?)?;
        let mut archives = Vec::new();
        for name in ARCHIVES {
            // File names differ in case between releases.
            let found = std::fs::read_dir(dir)?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name));
            // Else by name: DOS without long file names lists StarCraft.mpq as STARCRAF.MPQ,
            // and opens it when asked for the long name (it cuts names to 8.3).
            let path = found.map(|e| e.path()).or_else(|| Some(dir.join(name)).filter(|p| p.is_file()));
            if let Some(p) = path {
                archives.push(Mpq::open(&p)?);
            }
        }
        if archives.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("no StarCraft archives in {}", dir.display())));
        }
        Ok(Storage { archives, dir: Some(dir.to_path_buf()) })
    }

    /// The browser build: storm.dll and the archives' bytes, already in priority order.
    pub fn from_mem(storm: &[u8], archives: Vec<Vec<u8>>) -> io::Result<Storage> {
        crate::storm::load(storm)?;
        Ok(Storage { archives: archives.into_iter().map(Mpq::new).collect::<io::Result<_>>()?, dir: None })
    }

    /// `name` as a stream read on demand (music: a whole track is megabytes, decompressed
    /// as it plays); a file the archives keep whole or in memory is read whole.
    pub fn stream(&self, name: &str) -> io::Result<Stream> {
        let name = name.replace('/', "\\");
        for a in &self.archives {
            match a.stream(&name) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Ok(Some(s)) => return Ok(Stream::Mpq(s)),
                Ok(None) => return Ok(Stream::Mem(io::Cursor::new(a.read(&name)?.into()))),
                Err(e) => return Err(e),
            }
        }
        Ok(Stream::Mem(io::Cursor::new(self.read(&name)?.into())))
    }

    /// Read `name` ("unit/terran/marine.grp" or with backslashes) from the first
    /// archive that has it.
    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let name = name.replace('/', "\\");
        for a in &self.archives {
            match a.read(&name) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                r => return r,
            }
        }
        // Storm also opens a file from the install directory when no archive has it: some
        // releases ship font\font.gid and the fonts as loose files.
        if let Some(d) = &self.dir {
            if let Ok(data) = std::fs::read(d.join(name.replace('\\', "/"))) {
                return Ok(data);
            }
        }
        Err(io::Error::new(io::ErrorKind::NotFound, name))
    }
}

/// A file of the game read as a stream (`Storage::stream`).
pub enum Stream {
    Mpq(crate::mpq::MpqStream),
    Mem(io::Cursor<std::sync::Arc<[u8]>>),
}

impl io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Mpq(s) => s.read(buf),
            Stream::Mem(s) => s.read(buf),
        }
    }
}

impl io::Seek for Stream {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        match self {
            Stream::Mpq(s) => s.seek(to),
            Stream::Mem(s) => s.seek(to),
        }
    }
}
