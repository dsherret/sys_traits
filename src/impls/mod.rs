use std::path::PathBuf;

mod cwd;

pub use cwd::CwdSys;

#[cfg(feature = "real")]
// do not implement Copy so that swapping out the RealSys
// with another implementation that requires Clone based
// on compilation settings will not give a clippy error
#[derive(Debug, Default, Clone)]
pub struct RealSys;

#[cfg(all(
  feature = "real",
  not(target_arch = "wasm32"),
  any(
    all(target_os = "windows", feature = "winapi"),
    all(unix, feature = "libc")
  )
))]
pub use real::real_cache_dir_with_env;
#[cfg(all(
  feature = "real",
  not(target_arch = "wasm32"),
  any(
    all(target_os = "windows", feature = "winapi"),
    all(unix, feature = "libc")
  )
))]
pub use real::real_home_dir_with_env;

#[cfg(feature = "memory")]
mod in_memory;
#[cfg(all(feature = "real", not(target_arch = "wasm32"),))]
mod real;
#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
mod wasm;

#[cfg(feature = "memory")]
pub use in_memory::InMemoryDirEntry;
#[cfg(feature = "memory")]
pub use in_memory::InMemoryFile;
#[cfg(feature = "memory")]
pub use in_memory::InMemoryMetadata;
#[cfg(feature = "memory")]
pub use in_memory::InMemorySys;

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub use wasm::is_windows;

/// Checks if the current executing environment is Windows.
///
/// This may be useful to check when executing in Wasm.
#[cfg(not(all(feature = "wasm", target_arch = "wasm32")))]
pub fn is_windows() -> bool {
  cfg!(windows)
}

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub type RealFsFile = wasm::WasmFile;
#[cfg(all(feature = "real", not(target_arch = "wasm32")))]
pub type RealFsFile = real::RealFsFile;

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub type RealFsMetadata = wasm::WasmMetadata;
#[cfg(all(feature = "real", not(target_arch = "wasm32")))]
pub type RealFsMetadata = real::RealFsMetadata;

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub type RealFsDirEntry = wasm::WasmFsDirEntry;
#[cfg(all(feature = "real", not(target_arch = "wasm32")))]
pub type RealFsDirEntry = real::RealFsDirEntry;

/// Helper that converts a string to a path for Wasm.
///
/// This will handle converting Windows-style paths received from JS
/// to Unix-style paths that work in Wasm in Rust. This is unfortunately
/// necessary because Wasm code in Rust uses Unix-style paths and there's
/// no way to configure it to use Windows style paths when we know we're
/// running on Windows. This is not perfect, but will make things work in
/// 99% of scenarios, which is better than not working at all.
///
/// See and upvote: https://github.com/rust-lang/rust/issues/66621#issuecomment-2561279536
#[cfg(feature = "real")]
pub fn wasm_string_to_path(path: String) -> PathBuf {
  #[cfg(all(target_arch = "wasm32", feature = "wasm"))]
  {
    // one day we might have:
    // but for now, do this hack for windows users
    if wasm::is_windows() && is_windows_absolute_path(&path) {
      PathBuf::from("/").join(path.replace("\\", "/"))
    } else {
      PathBuf::from(path)
    }
  }
  #[cfg(any(not(target_arch = "wasm32"), not(feature = "wasm")))]
  {
    PathBuf::from(path)
  }
}

/// Helper that converts a path to a string for Wasm. The `wasm` feature
/// must be enabled for this to work.
///
/// This will convert a path to have backslashes for JS on Windows.
///
/// See notes on `wasm_string_to_path` for more information.
#[cfg(feature = "real")]
pub fn wasm_path_to_str(path: &std::path::Path) -> std::borrow::Cow<'_, str> {
  #[cfg(all(target_arch = "wasm32", feature = "wasm"))]
  {
    if wasm::is_windows() {
      windows_wasm_path_to_str(path)
    } else {
      path.to_string_lossy()
    }
  }
  #[cfg(any(not(target_arch = "wasm32"), not(feature = "wasm")))]
  {
    path.to_string_lossy()
  }
}

#[cfg(any(test, all(target_arch = "wasm32", feature = "wasm")))]
fn windows_wasm_path_to_str(
  path: &std::path::Path,
) -> std::borrow::Cow<'_, str> {
  let path = path.to_string_lossy();
  if let Some(stripped) = path.strip_prefix('/') {
    if is_windows_absolute_path(stripped) {
      return std::borrow::Cow::Owned(stripped.replace('/', "\\"));
    }
    let bytes = stripped.as_bytes();
    // Path::parent() on "/C:/dir" yields "/C:" in Unix-style Wasm paths
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
      return std::borrow::Cow::Owned(format!("{stripped}\\"));
    }
  }
  std::borrow::Cow::Owned(path.replace('/', "\\"))
}

/// Gets if the path is a Windows absolute path (ex. `C:\dir`), which
/// Rust doesn't consider absolute in Wasm because it uses Unix-style paths.
#[cfg(any(test, all(target_arch = "wasm32", feature = "wasm")))]
pub(super) fn is_windows_absolute_path(path: &str) -> bool {
  let bytes = path.as_bytes();
  bytes.len() >= 3
    && bytes[0].is_ascii_alphabetic()
    && bytes[1] == b':'
    && matches!(bytes[2], b'\\' | b'/')
}

/// Converts a finite, non-negative integral JS `f64` strictly below `2^64`
/// to `u64`.
#[cfg(any(test, all(target_arch = "wasm32", feature = "wasm")))]
pub(super) fn js_f64_to_u64(num: f64) -> Option<u64> {
  if num.is_finite()
    && num >= 0.0
    && num.fract() == 0.0
    && num < (1u128 << 64) as f64
  {
    Some(num as u64)
  } else {
    None
  }
}

#[cfg(any(not(windows), not(feature = "strip_unc")))]
#[inline]
#[allow(dead_code)]
pub(super) fn strip_unc_prefix(path: PathBuf) -> PathBuf {
  path
}

/// Strips the unc prefix (ex. \\?\) from Windows paths.
#[cfg(all(windows, feature = "strip_unc"))]
#[allow(dead_code)] // only used with the "real" feature
pub(super) fn strip_unc_prefix(path: PathBuf) -> PathBuf {
  use std::path::Component;
  use std::path::Prefix;

  let mut components = path.components();
  match components.next() {
    Some(Component::Prefix(prefix)) => {
      match prefix.kind() {
        // \\?\c:\path
        Prefix::VerbatimDisk(_) => {
          let mut path = PathBuf::new();
          path.push(prefix.as_os_str().to_string_lossy().replace(r"\\?\", ""));
          path.extend(components);
          path
        }
        // \\?\UNC\hostname\share_name\path
        Prefix::VerbatimUNC(hostname, share_name) => {
          let mut path = PathBuf::new();
          path.push(format!(
            r"\\{}\{}\",
            hostname.to_string_lossy(),
            share_name.to_string_lossy()
          ));
          path.extend(components.filter(|c| !matches!(c, Component::RootDir)));
          path
        }
        // Leave other verbatim paths (ex. \\?\Volume{guid}\path) as-is because
        // they have no equivalent non-verbatim form. For example, stripping
        // the prefix to \\Volume{guid}\path would make it a path to a server.
        _ => path,
      }
    }
    _ => path,
  }
}

#[cfg(test)]
mod wasm_path_tests {
  use std::path::Path;

  use super::is_windows_absolute_path;
  use super::windows_wasm_path_to_str;

  #[test]
  fn test_is_windows_absolute_path() {
    assert!(is_windows_absolute_path(r"C:\dir"));
    assert!(is_windows_absolute_path("c:/dir"));
    assert!(is_windows_absolute_path("Z:\\"));
    assert!(!is_windows_absolute_path("C:"));
    assert!(!is_windows_absolute_path("C:dir"));
    assert!(!is_windows_absolute_path("/C:/dir"));
    assert!(!is_windows_absolute_path("1:\\dir"));
    assert!(!is_windows_absolute_path("é:\\dir"));
    assert!(!is_windows_absolute_path(""));
  }

  #[test]
  fn test_windows_wasm_path_to_str() {
    assert_eq!(
      windows_wasm_path_to_str(Path::new("/C:/Users/test")),
      r"C:\Users\test"
    );
    assert_eq!(windows_wasm_path_to_str(Path::new("/C:/")), r"C:\");
    assert_eq!(windows_wasm_path_to_str(Path::new("/C:")), r"C:\");
    assert_eq!(windows_wasm_path_to_str(Path::new("/")), r"\");
    assert_eq!(
      windows_wasm_path_to_str(Path::new("//server/share/file.txt")),
      r"\\server\share\file.txt"
    );
    assert_eq!(
      windows_wasm_path_to_str(Path::new("/root_relative/file.txt")),
      r"\root_relative\file.txt"
    );
    assert_eq!(
      windows_wasm_path_to_str(Path::new("sub/file.txt")),
      r"sub\file.txt"
    );
    assert_eq!(
      windows_wasm_path_to_str(Path::new(r"C:\raw\file.txt")),
      r"C:\raw\file.txt"
    );
  }
}

#[cfg(test)]
mod wasm_number_tests {
  use super::js_f64_to_u64;

  #[test]
  fn test_js_f64_to_u64() {
    assert_eq!(js_f64_to_u64(0.0), Some(0));
    assert_eq!(js_f64_to_u64(-0.0), Some(0));
    assert_eq!(js_f64_to_u64(42.0), Some(42));
    assert_eq!(
      js_f64_to_u64(((1u64 << 53) - 1) as f64),
      Some((1u64 << 53) - 1)
    );
    // largest f64 strictly less than 2^64 is 2^64 - 2048
    assert_eq!(
      js_f64_to_u64((u64::MAX - 2047) as f64),
      Some(u64::MAX - 2047)
    );
    // u64::MAX rounds up to 2^64 in IEEE 754 f64
    assert_eq!(js_f64_to_u64(u64::MAX as f64), None);
    assert_eq!(js_f64_to_u64((1u128 << 64) as f64), None);
    assert_eq!(js_f64_to_u64(-1.0), None);
    assert_eq!(js_f64_to_u64(1.5), None);
    assert_eq!(js_f64_to_u64(f64::NAN), None);
    assert_eq!(js_f64_to_u64(f64::INFINITY), None);
    assert_eq!(js_f64_to_u64(f64::NEG_INFINITY), None);
  }
}

#[cfg(all(test, feature = "real", not(target_arch = "wasm32")))]
mod real_export_tests {
  use super::RealFsDirEntry;
  use super::RealFsFile;
  use super::RealFsMetadata;

  #[test]
  fn real_type_aliases_exported_regardless_of_wasm_feature() {
    fn assert_types<A, B, C>() {}
    assert_types::<RealFsFile, RealFsMetadata, RealFsDirEntry>();
  }
}

#[cfg(all(test, windows, feature = "strip_unc"))]
mod tests {
  use super::*;

  #[test]
  fn test_strip_unc_prefix() {
    let run_test = |input: &str, expected: &str| {
      assert_eq!(
        strip_unc_prefix(PathBuf::from(input)),
        PathBuf::from(expected),
        "input: {input}"
      );
    };

    run_test(r"C:\dir\file.txt", r"C:\dir\file.txt");
    run_test(r"\\?\C:\dir\file.txt", r"C:\dir\file.txt");
    run_test(r"\\?\C:\", r"C:\");
    run_test(r"\\server\share\file.txt", r"\\server\share\file.txt");
    run_test(
      r"\\?\UNC\server\share\dir\file.txt",
      r"\\server\share\dir\file.txt",
    );
    run_test(
      r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\dir\file.txt",
      r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\dir\file.txt",
    );
  }
}
