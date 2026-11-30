//! Publish a dump only after the complete transfer has been synced.
use super::{EdlError, Result};
use std::{fs::File, path::Path};

pub(super) fn write_dump(
    output: &Path,
    expected_bytes: u64,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    if expected_bytes == 0 {
        return Err(EdlError::Session("Dump size must be nonzero".into()));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // A whole-LUN read runs for a long time; fail before it starts rather
    // than when the disk fills. An unanswerable query does not block the dump.
    ensure_free_space(parent, fs4::available_space(parent).ok(), expected_bytes)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    write(temporary.as_file_mut())?;
    let actual = temporary.as_file().metadata()?.len();
    if actual != expected_bytes {
        return Err(EdlError::Session(format!(
            "Incomplete dump: expected {expected_bytes} bytes, received {actual}"
        )));
    }
    temporary.as_file().sync_all()?;
    temporary.persist(output).map_err(|error| error.error)?;
    Ok(())
}

fn ensure_free_space(folder: &Path, available: Option<u64>, expected_bytes: u64) -> Result<()> {
    match available {
        Some(available) if available < expected_bytes => Err(EdlError::Session(format!(
            "Not enough free space in {}: the dump needs {expected_bytes} bytes, {available} available",
            folder.display()
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn dump_larger_than_the_free_space_is_refused_up_front() {
        let folder = Path::new("out");
        assert!(ensure_free_space(folder, Some(7), 8).is_err());
        assert!(ensure_free_space(folder, Some(8), 8).is_ok());
        assert!(ensure_free_space(folder, None, 8).is_ok());
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("lun.img");
        let mut started = false;
        assert!(
            write_dump(&out, u64::MAX, |_| {
                started = true;
                Ok(())
            })
            .is_err()
        );
        assert!(!started);
    }
    #[test]
    fn failed_and_short_dumps_preserve_previous_backup() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("boot.img");
        for existing in [false, true] {
            if existing {
                std::fs::write(&out, b"previous").unwrap();
            }
            for fail in [false, true] {
                assert!(
                    write_dump(&out, 8, |file| {
                        file.write_all(b"part")?;
                        if fail {
                            return Err(EdlError::Session("disconnected".into()));
                        }
                        Ok(())
                    })
                    .is_err()
                );
                if existing {
                    assert_eq!(std::fs::read(&out).unwrap(), b"previous");
                } else {
                    assert!(!out.exists());
                }
                assert_eq!(
                    std::fs::read_dir(dir.path()).unwrap().count(),
                    usize::from(existing)
                );
            }
        }
        write_dump(&out, 8, |file| {
            file.write_all(b"complete")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"complete");
    }
}
