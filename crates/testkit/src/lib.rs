//! Dev-only test fixtures shared across the PitaGames crates.
//!
//! Nothing here is part of a shipped binary: `pitagames-testkit` is only ever a
//! `[dev-dependencies]` entry, so it never enters the production build graph.
//! It exists so the mod-release tests — which all need a pinned package as a zip
//! in memory — build that archive the same way instead of each carrying a copy.

use std::io::Write as _;

/// A zip holding `files`, each at the given path inside the archive.
///
/// The one fixture every mod-release test needs: a pinned package is a zip, so
/// building one in memory is how the fetch → verify → unpack tests run with no
/// network. Paths are used as given (a nested `dir/name` becomes a directory
/// entry), and the archive is stored with the default (deflate) options.
pub fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        for (name, data) in files {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    #[test]
    fn builds_a_readable_zip_with_every_named_file() {
        let bytes = zip_bytes(&[("install.sh", b"#!/bin/sh\n"), ("dir/data.bin", b"bytes")]);
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 2);

        let mut script = String::new();
        archive
            .by_name("install.sh")
            .unwrap()
            .read_to_string(&mut script)
            .unwrap();
        assert_eq!(script, "#!/bin/sh\n");

        let mut data = Vec::new();
        archive
            .by_name("dir/data.bin")
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(data, b"bytes");
    }
}
