use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

pub(crate) struct RotatingLog {
    pub(crate) current: &'static str,
    pub(crate) previous: &'static str,
    pub(crate) max_bytes: u64,
    pub(crate) label: &'static str,
}

impl RotatingLog {
    pub(crate) fn prepare(&self, directory: &Path) -> io::Result<()> {
        fs::create_dir_all(directory)?;
        for name in [self.current, self.previous] {
            let path = directory.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                    return Err(io::Error::other(format!(
                        "{} is not a regular file",
                        self.label
                    )));
                }
                Ok(metadata) if metadata.len() > self.max_bytes => fs::remove_file(path)?,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) fn touch(&self, directory: &Path) -> io::Result<()> {
        self.prepare(directory)?;
        open_log(&directory.join(self.current))?;
        Ok(())
    }

    pub(crate) fn append(&self, directory: &Path, entry: &[u8], durable: bool) -> io::Result<()> {
        self.prepare(directory)?;
        let path = directory.join(self.current);
        let mut file = open_log(&path)?;
        let length = file.metadata()?.len();
        if length > self.max_bytes {
            drop(file);
            fs::remove_file(&path)?;
            file = open_log(&path)?;
        } else if length.saturating_add(entry.len() as u64) > self.max_bytes {
            drop(file);
            let previous = directory.join(self.previous);
            match fs::remove_file(&previous) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            fs::rename(&path, previous)?;
            file = open_log(&path)?;
        }
        file.write_all(entry)?;
        if durable {
            file.sync_data()?;
        }
        Ok(())
    }
}

fn open_log(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}
