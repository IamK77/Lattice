//! What a tool is about to replace, kept beside the conversation it works for.

use std::io;
use std::path::Path;

use super::objects::{location, Objects};
use super::ObjectRef;

/// Keep `content` in `folder`, whose parent has to exist. Only the person can
/// read it there, since it may be an old secret. When this returns, it is on
/// the disk, so what it came from can be replaced.
pub(crate) fn keep(folder: &Path, mut content: &[u8]) -> io::Result<ObjectRef> {
    let objects = Objects::open_location(location(folder)?)?;
    let limit = content.len() as u64;
    objects.put(&mut content, limit)
}

/// What was kept in `folder`. It is checked against its name.
pub(crate) fn kept(folder: &Path, of: &ObjectRef) -> io::Result<Vec<u8>> {
    // Opening it would make it
    if !std::fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let mut content = Vec::new();
    Objects::open_location(location(folder)?)?.copy(of, &mut content)?;
    Ok(content)
}
