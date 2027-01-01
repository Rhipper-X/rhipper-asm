//! An `ar` archive of objects. The file is the mark `!<arch>` and then its members, each behind a
//! header of sixty bytes of text: the name, four fields nobody here reads, and the size. A member
//! starts at an even offset.
//!
//! Two members are tables and not objects: `/` is the archiver's index of symbols, and `//` has
//! the names that are too long for a header, which then says `/` and the offset of its name.
//! The linker does not trust the index to be there; it reads each member's own symbols instead.

use crate::object::Object;
use crate::{Error, Result};

/// The mark an archive starts with.
const MARK: &[u8] = b"!<arch>\n";

/// A read archive: its members that are objects, in the file's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub name: String,
    pub members: Vec<Object>,
}

impl Archive {
    /// A file starts with the mark of an archive.
    pub fn is(file: &[u8]) -> bool {
        file.starts_with(MARK)
    }

    /// Reads an archive and every object in it. A member that is not an ELF file is passed over.
    ///
    /// # Errors
    /// When the file is not an archive, a header is broken, or an ELF member does not parse.
    pub fn parse(name: &str, file: &[u8]) -> Result<Self> {
        let bad = |what: &str| Error::Archive { name: name.to_owned(), what: what.to_owned() };
        if !Self::is(file) {
            return Err(bad("it is not an archive"));
        }
        let mut members = Vec::new();
        let mut long_names: &[u8] = &[];
        let mut at = MARK.len();
        while at < file.len() {
            let header = file.get(at..at + 60).ok_or_else(|| bad("a member's header is cut short"))?;
            if &header[58..] != b"`\n" {
                return Err(bad("a member's header does not end as one"));
            }
            let field = |from: usize, to: usize| String::from_utf8_lossy(&header[from..to]).trim_end().to_owned();
            let size: usize = field(48, 58).parse().map_err(|_| bad("a member's size is not a number"))?;
            let body = file.get(at + 60..at + 60 + size).ok_or_else(|| bad("a member runs past the end of the file"))?;
            at += 60 + size + (size & 1);

            let title = field(0, 16);
            if title == "/" || title == "/SYM64/" {
                continue;
            }
            if title == "//" {
                long_names = body;
                continue;
            }
            let member = match title.strip_prefix('/').map(str::parse::<usize>) {
                // A long name ends at a slash and a line feed in the table of names.
                Some(Ok(offset)) => {
                    let rest = long_names.get(offset..).ok_or_else(|| bad("a member's long name is not there"))?;
                    let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
                    String::from_utf8_lossy(&rest[..end]).trim_end_matches('/').to_owned()
                }
                _ => title.strip_suffix('/').unwrap_or(&title).to_owned(),
            };
            if body.starts_with(b"\x7fELF") {
                members.push(Object::parse(&format!("{name}({member})"), body)?);
            }
        }
        Ok(Self { name: name.to_owned(), members })
    }
}
