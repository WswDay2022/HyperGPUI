//! Relative path types for deltadb.
//!
//! Provides [`RelPath`] and [`RelPathBuf`] — path types that are guaranteed to be
//! relative, normalized, and valid unicode. Internally stored in POSIX (`/`-delimited)
//! format regardless of host platform.
//!
//! Adapted from Zed's `util::rel_path` module.

use std::{
    borrow::Cow,
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::rel_path::RelPath;

pub mod abs_path;
pub mod rel_path;

pub trait PathExt {
    fn to_rel_path_buf(&self) -> anyhow::Result<rel_path::RelPathBuf>;
}

impl<T: AsRef<Path> + ?Sized> PathExt for T {
    fn to_rel_path_buf(&self) -> anyhow::Result<rel_path::RelPathBuf> {
        Ok(RelPath::new(self.as_ref(), PathStyle::local())?.into_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathStyle {
    Unix,
    Windows,
}

impl PathStyle {
    #[cfg(target_os = "windows")]
    pub const fn local() -> Self {
        PathStyle::Windows
    }

    #[cfg(not(target_os = "windows"))]
    pub const fn local() -> Self {
        PathStyle::Unix
    }

    #[inline]
    pub fn primary_separator(&self) -> &'static str {
        match self {
            PathStyle::Unix => "/",
            PathStyle::Windows => "\\",
        }
    }

    pub fn separators(&self) -> &'static [&'static str] {
        match self {
            PathStyle::Unix => &["/"],
            PathStyle::Windows => &["\\", "/"],
        }
    }

    pub fn separators_ch(&self) -> &'static [char] {
        match self {
            PathStyle::Unix => &['/'],
            PathStyle::Windows => &['\\', '/'],
        }
    }

    /// Legacy string predicate. For Windows this also accepts root-relative paths
    /// such as `\work`; use [`Self::is_fully_qualified`] to distinguish them.
    pub fn is_absolute(&self, path_like: &str) -> bool {
        path_like.starts_with('/')
            || *self == PathStyle::Windows
                && (path_like.starts_with('\\')
                    || path_like
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic())
                        && path_like[1..]
                            .strip_prefix(':')
                            .is_some_and(|path| path.starts_with('/') || path.starts_with('\\')))
    }

    /// Whether `path` starts at a root in this style, without consulting the host.
    /// In Windows style, `\work` is rooted, but `C:work` is not.
    pub fn has_root(&self, path: &Path) -> bool {
        let bytes = path.as_os_str().as_encoded_bytes();
        PathHead::parse(*self, bytes).has_root(*self, bytes)
    }

    /// Whether `path` is absolute in this style without a current directory or drive.
    /// In Windows style, neither `\work` nor `C:work` is fully qualified.
    pub fn is_fully_qualified(&self, path: &Path) -> bool {
        let bytes = path.as_os_str().as_encoded_bytes();
        let head = PathHead::parse(*self, bytes);
        (self.is_posix() || head.prefix_len != 0) && head.has_root(*self, bytes)
    }

    pub fn is_windows(&self) -> bool {
        *self == PathStyle::Windows
    }

    pub fn is_posix(&self) -> bool {
        *self == PathStyle::Unix
    }

    pub fn join(self, left: impl AsRef<Path>, right: impl AsRef<Path>) -> Option<String> {
        let right = right.as_ref().to_str()?;
        if is_absolute(right, self) {
            return None;
        }
        let left = left.as_ref().to_str()?;
        if left.is_empty() {
            Some(right.into())
        } else {
            Some(format!(
                "{left}{}{right}",
                if left.ends_with(self.primary_separator()) {
                    ""
                } else {
                    self.primary_separator()
                }
            ))
        }
    }

    pub fn join_path(
        self,
        left: impl AsRef<Path>,
        right: impl AsRef<Path>,
    ) -> anyhow::Result<PathBuf> {
        let left = left
            .as_ref()
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Path contains invalid UTF-8"))?;
        let right = right.as_ref();
        let right_string = right
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Path contains invalid UTF-8"))?;
        let joined = self
            .join(left, right_string)
            .ok_or_else(|| anyhow::anyhow!("Path must be relative: {right:?}"))?;
        Ok(PathBuf::from(self.normalize(&joined)))
    }

    /// Legacy string normalization. Windows-style input uses the host parser;
    /// use [`Self::normalize_lexically`] for host-independent parsing.
    pub fn normalize(self, path_like: &str) -> String {
        match self {
            PathStyle::Windows => crate::normalize_path(Path::new(path_like))
                .to_string_lossy()
                .into_owned(),
            PathStyle::Unix => {
                let is_absolute = path_like.starts_with('/');
                let remainder = if is_absolute {
                    path_like.trim_start_matches('/')
                } else {
                    path_like
                };

                let mut components = Vec::new();
                for component in remainder.split(self.separators_ch()) {
                    match component {
                        "" | "." => {}
                        ".." => {
                            if components
                                .last()
                                .is_some_and(|component| *component != "..")
                            {
                                components.pop();
                            } else if !is_absolute {
                                components.push(component);
                            }
                        }
                        component => components.push(component),
                    }
                }

                let normalized = components.join(self.primary_separator());
                if is_absolute && normalized.is_empty() {
                    "/".to_string()
                } else if is_absolute {
                    format!("/{normalized}")
                } else {
                    normalized
                }
            }
        }
    }

    /// Normalizes separators and resolves `.` and `..` using this style rather
    /// than the host's path parser. This is lexical only; it does not resolve
    /// symlinks, current directories, or drive-relative paths.
    ///
    /// Unlike [`Self::normalize`], this accepts native non-Unicode paths. It
    /// retains unmatched `..` on relative paths and returns `.` if a nonempty
    /// relative path cancels out. Windows prefix spelling stays intact, and `/`
    /// in the body of a verbatim (`\\?\`) path is not a separator.
    pub fn normalize_lexically(self, path: impl AsRef<Path>) -> PathBuf {
        let bytes = path.as_ref().as_os_str().as_encoded_bytes();
        let head = PathHead::parse(self, bytes);
        let rooted = head.has_root(self, bytes);
        let rest = &bytes[head.prefix_len..];
        let separator = self.primary_separator().as_bytes()[0];
        let is_separator = |b| head.is_separator(self, b);

        let mut normalized = Vec::with_capacity(bytes.len());
        normalized.extend_from_slice(&bytes[..head.prefix_len]);
        if head.has_physical_root(self, bytes) {
            normalized.push(separator);
        }
        let body_start = normalized.len();

        for component in rest.split(|&b| is_separator(b)) {
            match component {
                b"" | b"." => continue,
                b".." => {
                    let body = &normalized[body_start..];
                    let last = body.iter().rposition(|&b| b == separator);
                    let last_component = &body[last.map_or(0, |index| index + 1)..];
                    if !last_component.is_empty() && last_component != b".." {
                        normalized.truncate(body_start + last.unwrap_or(0));
                        continue;
                    }
                    if rooted {
                        continue;
                    }
                }
                _ => {}
            }
            if normalized.len() != body_start {
                normalized.push(separator);
            }
            normalized.extend_from_slice(component);
        }

        if normalized.is_empty() && !bytes.is_empty() {
            normalized.push(b'.');
        } else if self.is_windows() && body_start == 0 && has_drive_prefix(&normalized) {
            // Removing a leading `.` or a cancelled component must not turn a
            // prefix-like component into an actual drive prefix.
            normalized.splice(..0, *br".\");
        }

        // SAFETY: The input's encoded bytes are cut only at ASCII separators
        // or just after a drive's ASCII colon. Kept slices are copied intact
        // and are joined only across ASCII punctuation or separators, so no
        // opaque encoded sequence can be split or merged (including on Windows).
        PathBuf::from(unsafe { OsString::from_encoded_bytes_unchecked(normalized) })
    }

    pub fn split(self, path_like: &str) -> (Option<&str>, &str) {
        let Some(pos) = path_like.rfind(self.primary_separator()) else {
            return (None, path_like);
        };
        let filename_start = pos + self.primary_separator().len();
        (
            Some(&path_like[..filename_start]),
            &path_like[filename_start..],
        )
    }

    pub fn strip_prefix<'a>(
        &self,
        child: &'a Path,
        parent: &'a Path,
    ) -> Option<std::borrow::Cow<'a, RelPath>> {
        let parent = parent.to_str()?;
        if parent.is_empty() {
            return RelPath::new(child, *self).ok();
        }
        let parent = self
            .separators()
            .iter()
            .find_map(|sep| parent.strip_suffix(sep))
            .unwrap_or(parent);
        let child = child.to_str()?;

        // Match behavior of std::path::Path, which is case-insensitive for drive letters (e.g., "C:" == "c:")
        let stripped = if self.is_windows()
            && child.as_bytes().get(1) == Some(&b':')
            && parent.as_bytes().get(1) == Some(&b':')
            && child.as_bytes()[0].eq_ignore_ascii_case(&parent.as_bytes()[0])
        {
            child[2..].strip_prefix(&parent[2..])?
        } else {
            child.strip_prefix(parent)?
        };
        if let Some(relative) = self
            .separators()
            .iter()
            .find_map(|sep| stripped.strip_prefix(sep))
        {
            RelPath::new(relative.as_ref(), *self).ok()
        } else if stripped.is_empty() {
            Some(Cow::Borrowed(RelPath::empty()))
        } else {
            None
        }
    }
}

#[derive(Default)]
struct PathHead {
    prefix_len: usize,
    implicit_root: bool,
    verbatim: bool,
}

impl PathHead {
    fn parse(style: PathStyle, bytes: &[u8]) -> Self {
        if !style.is_windows() {
            return Self::default();
        }
        if has_drive_prefix(bytes) {
            return Self {
                prefix_len: 2,
                ..Self::default()
            };
        }
        if let Some(rest) = bytes.strip_prefix(br"\\?\") {
            // Only the exact backslash introducer requests verbatim parsing.
            // As in native Windows paths, UNC's marker can end with either slash.
            let prefix_len = match rest {
                [b'U', b'N', b'C', slash, body @ ..] if is_windows_separator(*slash) => {
                    8 + unc_len(body, |b| b == b'\\').0
                }
                _ => 4 + component_len(rest, |b| b == b'\\'),
            };
            return Self {
                prefix_len,
                implicit_root: true,
                verbatim: true,
            };
        }
        if let [a, b, rest @ ..] = bytes
            && is_windows_separator(*a)
            && is_windows_separator(*b)
        {
            let prefix_len = match rest {
                [b'.', slash, device @ ..] if is_windows_separator(*slash) => {
                    4 + component_len(device, is_windows_separator)
                }
                _ => {
                    let (len, complete) = unc_len(rest, is_windows_separator);
                    if !complete {
                        return Self::default();
                    }
                    2 + len
                }
            };
            return Self {
                prefix_len,
                implicit_root: true,
                verbatim: false,
            };
        }
        Self::default()
    }

    fn is_separator(&self, style: PathStyle, byte: u8) -> bool {
        match style {
            PathStyle::Unix => byte == b'/',
            PathStyle::Windows if self.verbatim => byte == b'\\',
            PathStyle::Windows => is_windows_separator(byte),
        }
    }

    fn has_physical_root(&self, style: PathStyle, bytes: &[u8]) -> bool {
        bytes
            .get(self.prefix_len)
            .is_some_and(|&byte| self.is_separator(style, byte))
    }

    fn has_root(&self, style: PathStyle, bytes: &[u8]) -> bool {
        self.implicit_root || self.has_physical_root(style, bytes)
    }
}

fn has_drive_prefix(bytes: &[u8]) -> bool {
    matches!(bytes, [letter, b':', ..] if letter.is_ascii_alphabetic())
}

fn is_windows_separator(byte: u8) -> bool {
    matches!(byte, b'\\' | b'/')
}

fn component_len(bytes: &[u8], is_separator: impl Fn(u8) -> bool) -> usize {
    bytes
        .iter()
        .position(|&byte| is_separator(byte))
        .unwrap_or(bytes.len())
}

// An ordinary UNC prefix needs both a server and a share. Verbatim UNC
// reserves its prefix even if either part is absent.
fn unc_len(bytes: &[u8], is_separator: impl Fn(u8) -> bool) -> (usize, bool) {
    let mut parts = bytes.splitn(3, |&byte| is_separator(byte));
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    if share.is_empty() {
        (server.len(), false)
    } else {
        (server.len() + 1 + share.len(), !server.is_empty())
    }
}

fn is_absolute(path_like: &str, path_style: PathStyle) -> bool {
    path_like.starts_with('/')
        || path_style == PathStyle::Windows
            && (path_like.starts_with('\\')
                || path_like
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                    && path_like[1..]
                        .strip_prefix(':')
                        .is_some_and(|path| path.starts_with('/') || path.starts_with('\\')))
}

/// Normalizes a path by resolving `.` and `..` components without
/// requiring the path to exist on disk (unlike `canonicalize`).
pub fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut components = path.components().peekable();
    let mut ret = if let Some(c @ Component::Prefix(..)) = components.peek().cloned() {
        components.next();
        PathBuf::from(c.as_os_str())
    } else {
        PathBuf::new()
    };

    for component in components {
        match component {
            Component::Prefix(..) => unreachable!(),
            Component::RootDir => {
                ret.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                ret.pop();
            }
            Component::Normal(c) => {
                ret.push(c);
            }
        }
    }
    ret
}

#[cfg(test)]
mod tests {
    use super::PathStyle;
    use std::{ffi::OsStr, path::Path};

    #[test]
    fn styled_root_distinguishes_windows_path_kinds() {
        for (input, rooted, fully_qualified) in [
            ("", false, false),
            (r"folder\file", false, false),
            (r"C:", false, false),
            (r"C:folder\file", false, false),
            (r"\folder\file", true, false),
            ("/folder/file", true, false),
            (r"C:\folder\file", true, true),
            ("c:/folder/file", true, true),
            (r"\\server", true, false),
            (r"\\server\share", true, true),
            ("//server/share", true, true),
            (r"\\.\COM42", true, true),
            (r"\\?\C:", true, true),
            (r"\\?\C:\folder\file", true, true),
            (r"\\?\UNC\server\share", true, true),
            (r"\\?\Volume{abc}\folder", true, true),
        ] {
            let path = Path::new(input);
            assert_eq!(PathStyle::Windows.has_root(path), rooted, "{input:?}");
            assert_eq!(
                PathStyle::Windows.is_fully_qualified(path),
                fully_qualified,
                "{input:?}"
            );
            assert_eq!(PathStyle::Unix.has_root(path), input.starts_with('/'));
            assert_eq!(
                PathStyle::Unix.is_fully_qualified(path),
                input.starts_with('/')
            );
            #[cfg(windows)]
            {
                assert_eq!(path.has_root(), rooted, "native {input:?}");
                assert_eq!(path.is_absolute(), fully_qualified, "native {input:?}");
            }
        }
    }

    #[test]
    fn lexical_normalization_is_explicitly_styled() {
        use PathStyle::{Unix, Windows};
        for (style, input, expected) in [
            (Unix, "", ""),
            (Unix, "///a//./b/../c/", "/a/c"),
            (Unix, "/../../a", "/a"),
            (Unix, "a/../../b", "../b"),
            (Unix, "a/..", "."),
            (Unix, r"a\..\b", r"a\..\b"),
            (Unix, "C:/work/../file", "C:/file"),
            (Windows, "", ""),
            (Windows, "C:/work//./a/../file", r"C:\work\file"),
            (Windows, r"C:\..\..", r"C:\"),
            (Windows, r"C:a\..", r"C:"),
            (Windows, r"C:a\..\..\file", r"C:..\file"),
            (Windows, r"\..\file", r"\file"),
            (Windows, r"a\..\..\file", r"..\file"),
            (Windows, r"a\..", "."),
            (Windows, r"a\..\C:part", r".\C:part"),
            (Windows, r"\\server", r"\server"),
            (Windows, r"\\server\share", r"\\server\share"),
            (
                Windows,
                r"//server/share/../../file",
                r"//server/share\file",
            ),
            (Windows, r"//?/C:/work/file", r"//?/C:\work\file"),
            (Windows, r"\\.\COM42", r"\\.\COM42"),
            (Windows, r"\\.\pipe\a/../name", r"\\.\pipe\name"),
            (Windows, r"\\?\C:\a\..\b/file", r"\\?\C:\b/file"),
            (
                Windows,
                r"\\?\UNC\server\share\..\file",
                r"\\?\UNC\server\share\file",
            ),
        ] {
            let actual = style.normalize_lexically(input);
            // Path equality itself is host-dependent, so assert exact spelling.
            assert_eq!(
                actual.as_os_str(),
                OsStr::new(expected),
                "{style:?} {input:?}"
            );
            assert_eq!(
                style.normalize_lexically(&actual).as_os_str(),
                actual.as_os_str()
            );
        }
    }

    #[test]
    fn legacy_join_and_strip_prefix_keep_their_contracts() {
        use PathStyle::{Unix, Windows};
        assert_eq!(Unix.join("/home/user", "/work"), None);
        assert_eq!(Windows.join(r"C:\base", r"D:\work"), None);
        assert_eq!(Windows.join(r"C:\base", r"\work"), None);
        assert_eq!(Unix.join("", "work").as_deref(), Some("work"));
        assert_eq!(
            Windows.join(r"C:\base\", "work").as_deref(),
            Some(r"C:\base\work")
        );
        assert_eq!(
            Unix.join_path("/home/user/dev", "worktrees")
                .unwrap()
                .as_os_str(),
            OsStr::new("/home/user/dev/worktrees")
        );
        assert_eq!(
            Windows
                .join_path(r"C:\Users\user\dev", "worktrees")
                .unwrap()
                .as_os_str(),
            OsStr::new(r"C:\Users\user\dev\worktrees")
        );
        assert!(Windows.join_path(r"C:\base", r"\work").is_err());

        for (style, child, parent, expected) in [
            (Unix, "a/b", "", Some("a/b")),
            (Unix, "/a/b", "", None),
            (Unix, "/a/b", "/", Some("a/b")),
            (Unix, "/a//b", "/a/", None),
            (Unix, "/ab", "/a", None),
            (Windows, r"C:\a\b/c", r"c:\a\", Some("b/c")),
            (Windows, r"C:\a\\b", r"C:\a\", None),
            (Windows, r"C:\a", r"c:\a", Some("")),
            (Windows, r"C:\a", "", None),
        ] {
            let result = style.strip_prefix(Path::new(child), Path::new(parent));
            assert_eq!(result.as_ref().map(|path| path.as_unix_str()), expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn both_styles_preserve_native_unpaired_surrogates() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};

        let native = |before: &str, after: &str| {
            let wide: Vec<_> = before
                .encode_utf16()
                .chain([0xD800])
                .chain(after.encode_utf16())
                .collect();
            OsString::from_wide(&wide)
        };
        for (style, input, expected) in [
            (
                PathStyle::Windows,
                native("C:/work/", "/a/../file"),
                native(r"C:\work\", r"\file"),
            ),
            (
                PathStyle::Windows,
                native("//server-", "/share/../file"),
                native("//server-", r"/share\file"),
            ),
            (
                PathStyle::Unix,
                native("/work/", "/a/../file"),
                native("/work/", "/file"),
            ),
        ] {
            let path = Path::new(&input);
            assert!(path.to_str().is_none());
            assert!(style.has_root(path));
            assert!(style.is_fully_qualified(path));
            assert_eq!(style.normalize_lexically(path).as_os_str(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn both_styles_preserve_native_non_utf8_bytes() {
        use std::os::unix::ffi::OsStrExt;

        for (style, input, expected) in [
            (
                PathStyle::Windows,
                &b"C:/work/\xff/a/../file"[..],
                &b"C:\\work\\\xff\\file"[..],
            ),
            (
                PathStyle::Unix,
                &b"/work/\xff/a/../file"[..],
                &b"/work/\xff/file"[..],
            ),
        ] {
            let path = Path::new(OsStr::from_bytes(input));
            assert!(path.to_str().is_none());
            assert!(style.has_root(path));
            assert!(style.is_fully_qualified(path));
            assert_eq!(
                style.normalize_lexically(path).as_os_str().as_bytes(),
                expected
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn both_styles_normalize_to_an_existing_windows_file() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("目录");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("fixture.txt"), b"fixture").unwrap();

        for (style, input) in [
            (PathStyle::Windows, r".\目录//unused\..\fixture.txt"),
            (PathStyle::Unix, "./目录//unused/../fixture.txt"),
        ] {
            let path = temp.path().join(style.normalize_lexically(input));
            assert_eq!(std::fs::read(path).unwrap(), b"fixture");
        }
    }
}
