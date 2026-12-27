use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Error;
use std::io::ErrorKind;
use std::io::Result;
use std::path::Component;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use parking_lot::RwLock;

use crate::*;

#[derive(Debug, Clone)]
pub struct InMemoryFile {
  sys: InMemorySys,
  inner: Arc<RwLock<FileInner>>,
  pos: usize,
  append: bool,
}

impl FsFile for InMemoryFile {}

#[derive(Debug)]
struct FileInner {
  accessed: SystemTime,
  created: SystemTime,
  changed: SystemTime,
  modified: SystemTime,
  data: Vec<u8>,
  mode: u32,
}

#[derive(Debug)]
struct File {
  name: String,
  inner: Arc<RwLock<FileInner>>,
}

#[derive(Debug)]
enum DirectoryEntry {
  File(File),
  Directory(Directory),
  Symlink(Symlink),
}

impl DirectoryEntry {
  fn name(&self) -> &str {
    match self {
      DirectoryEntry::File(f) => &f.name,
      DirectoryEntry::Directory(d) => &d.name,
      DirectoryEntry::Symlink(s) => &s.name,
    }
  }

  fn file_type(&self) -> FileType {
    match self {
      DirectoryEntry::File(_) => FileType::File,
      DirectoryEntry::Directory(_) => FileType::Dir,
      DirectoryEntry::Symlink(_) => FileType::Symlink,
    }
  }

  fn len(&self) -> u64 {
    match self {
      DirectoryEntry::File(f) => f.inner.read().data.len() as u64,
      DirectoryEntry::Directory(_) => 0,
      DirectoryEntry::Symlink(_) => 0,
    }
  }

  fn accessed(&self) -> SystemTime {
    match self {
      DirectoryEntry::File(f) => f.inner.read().accessed,
      DirectoryEntry::Directory(d) => d.inner.read().accessed,
      DirectoryEntry::Symlink(s) => s.inner.read().accessed,
    }
  }

  fn created(&self) -> SystemTime {
    match self {
      DirectoryEntry::File(f) => f.inner.read().created,
      DirectoryEntry::Directory(d) => d.inner.read().created,
      DirectoryEntry::Symlink(s) => s.inner.read().created,
    }
  }

  fn changed(&self) -> SystemTime {
    match self {
      DirectoryEntry::File(f) => f.inner.read().changed,
      DirectoryEntry::Directory(d) => d.inner.read().changed,
      DirectoryEntry::Symlink(s) => s.inner.read().changed,
    }
  }

  fn modified(&self) -> SystemTime {
    match self {
      DirectoryEntry::File(f) => f.inner.read().modified,
      DirectoryEntry::Directory(d) => d.inner.read().modified,
      DirectoryEntry::Symlink(s) => s.inner.read().modified,
    }
  }

  fn mode(&self) -> u32 {
    match self {
      DirectoryEntry::File(f) => f.inner.read().mode,
      DirectoryEntry::Directory(d) => d.inner.read().mode,
      DirectoryEntry::Symlink(s) => s.inner.read().mode,
    }
  }

  fn set_filetimes(
    &self,
    atime: SystemTime,
    mtime: SystemTime,
    changed: SystemTime,
  ) {
    match self {
      DirectoryEntry::Directory(entry) => {
        let mut entry = entry.inner.write();
        entry.accessed = atime;
        entry.changed = changed;
        entry.modified = mtime;
      }
      DirectoryEntry::File(entry) => {
        let mut entry = entry.inner.write();
        entry.accessed = atime;
        entry.changed = changed;
        entry.modified = mtime;
      }
      DirectoryEntry::Symlink(symlink) => {
        let mut inner = symlink.inner.write();
        inner.accessed = atime;
        inner.changed = changed;
        inner.modified = mtime;
      }
    }
  }
}

#[derive(Debug)]
struct SymlinkInner {
  accessed: SystemTime,
  created: SystemTime,
  changed: SystemTime,
  modified: SystemTime,
  mode: u32,
}

#[derive(Debug)]
struct Symlink {
  name: String,
  target: PathBuf,
  inner: RwLock<SymlinkInner>,
}

#[derive(Debug)]
struct DirectoryInner {
  accessed: SystemTime,
  created: SystemTime,
  changed: SystemTime,
  modified: SystemTime,
  mode: u32,
}

#[derive(Debug)]
struct Directory {
  name: String,
  inner: RwLock<DirectoryInner>,
  entries: Vec<DirectoryEntry>,
}

enum LookupEntry<'a> {
  NotFound(PathBuf),
  Found(PathBuf, &'a DirectoryEntry),
}

enum LookupNoFollowEntry<'a> {
  NotFound(PathBuf),
  Symlink {
    current_path: PathBuf,
    target_path: PathBuf,
    entry: &'a Symlink,
  },
  Found(PathBuf, &'a DirectoryEntry),
}

enum LookupUntilSymlinkEntry<'a> {
  Done(LookupNoFollowEntry<'a>),
  /// A symlink was found before the final component.
  MidPathSymlink {
    target_path: PathBuf,
    resolved_path: PathBuf,
  },
}

/// Same as Linux's limit.
const MAX_MID_PATH_SYMLINKS: usize = 40;

#[derive(Debug)]
struct InMemorySysInner {
  // Linux/Mac will always have one dir here, but Windows
  // may have multiple per drive.
  system_root: Vec<DirectoryEntry>,
  cwd: PathBuf,
  thread_sleep_enabled: bool,
  random_seed: Option<u64>,
  #[cfg(any(not(feature = "getrandom"), target_arch = "wasm32"))]
  fallback_random_state: u64,
  envs: HashMap<OsString, OsString>,
  time: Option<SystemTime>,
  umask: u32,
}

impl InMemorySysInner {
  fn to_absolute_path(&self, p: &Path) -> PathBuf {
    if p.as_os_str().is_empty() {
      PathBuf::new()
    } else if p.is_absolute() {
      normalize_path(p)
    } else {
      normalize_path(&self.cwd.join(p))
    }
  }

  fn time_now(&self) -> SystemTime {
    self.time.unwrap_or_else(SystemTime::now)
  }

  fn lookup_entry<'a>(
    &'a self,
    path: &Path,
  ) -> Result<(PathBuf, &'a DirectoryEntry)> {
    match self.lookup_entry_detail(path)? {
      LookupEntry::Found(path, entry) => Ok((path, entry)),
      LookupEntry::NotFound(_) => Err(Error::new(
        ErrorKind::NotFound,
        format!("Path not found: '{}'", path.display()),
      )),
    }
  }

  fn lookup_entry_detail<'a>(&'a self, path: &Path) -> Result<LookupEntry<'a>> {
    let mut seen_entries = HashSet::new();
    let mut path = Cow::Borrowed(path);

    loop {
      match self.lookup_entry_detail_no_follow(&path)? {
        LookupNoFollowEntry::NotFound(path) => {
          return Ok(LookupEntry::NotFound(path));
        }
        LookupNoFollowEntry::Found(path, entry) => {
          return Ok(LookupEntry::Found(path, entry));
        }
        LookupNoFollowEntry::Symlink {
          current_path,
          target_path,
          ..
        } => {
          if seen_entries.is_empty() {
            // add the original path at this point in order to avoid allocating when we
            // don't have symlinks
            seen_entries.insert(current_path.clone());
          }
          if !seen_entries.insert(target_path.clone()) {
            return Err(Error::new(
              ErrorKind::Other,
              format!("Symlink loop detected resolving '{}'", path.display()),
            ));
          }
          path = Cow::Owned(target_path);
        }
      }
    }
  }

  fn lookup_entry_detail_no_follow<'a>(
    &'a self,
    path: &Path,
  ) -> Result<LookupNoFollowEntry<'a>> {
    let mut path = Cow::Borrowed(path);
    let mut followed_count = 0;
    loop {
      match self.lookup_entry_detail_until_symlink(&path)? {
        LookupUntilSymlinkEntry::Done(entry) => return Ok(entry),
        // only the final component isn't followed, so follow
        // this symlink found in the middle of the path
        LookupUntilSymlinkEntry::MidPathSymlink { resolved_path, .. } => {
          followed_count += 1;
          if followed_count > MAX_MID_PATH_SYMLINKS {
            return Err(Error::new(
              ErrorKind::Other,
              format!("Symlink loop detected resolving '{}'", path.display()),
            ));
          }
          path = Cow::Owned(resolved_path);
        }
      }
    }
  }

  fn lookup_entry_detail_until_symlink<'a>(
    &'a self,
    path: &Path,
  ) -> Result<LookupUntilSymlinkEntry<'a>> {
    let mut final_path = Vec::new();
    let mut comps = path.components().peekable();
    if comps.peek().is_none() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }

    let mut entries = &self.system_root;
    while let Some(comp) = comps.next() {
      final_path.push(comp);
      let comp = match comp {
        Component::RootDir => Cow::Borrowed(""),
        Component::Prefix(component) => {
          let component = component.as_os_str().to_string_lossy();
          if let Some(comp) = comps.next() {
            final_path.push(comp);
          }
          component
        }
        component => component.as_os_str().to_string_lossy(),
      };
      let pos = match entries.binary_search_by(|e| e.name().cmp(&comp)) {
        Ok(p) => p,
        Err(_) => {
          return Ok(LookupUntilSymlinkEntry::Done(
            LookupNoFollowEntry::NotFound(
              final_path.into_iter().chain(comps).collect(),
            ),
          ));
        }
      };

      match &entries[pos] {
        DirectoryEntry::Directory(dir) => {
          if comps.peek().is_none() {
            return Ok(LookupUntilSymlinkEntry::Done(
              LookupNoFollowEntry::Found(
                final_path.into_iter().collect(),
                &entries[pos],
              ),
            ));
          } else {
            entries = &dir.entries;
          }
        }
        DirectoryEntry::File(_) => {
          if comps.peek().is_none() {
            return Ok(LookupUntilSymlinkEntry::Done(
              LookupNoFollowEntry::Found(
                final_path.into_iter().collect(),
                &entries[pos],
              ),
            ));
          } else {
            return Err(Error::new(
              ErrorKind::Other,
              "Path leads into a file or symlink",
            ));
          }
        }
        DirectoryEntry::Symlink(symlink) => {
          let current_path = final_path.into_iter().collect::<PathBuf>();
          // relative targets are relative to the symlink's directory
          let symlink_dir = current_path.parent().unwrap_or(&current_path);
          let target_path = normalize_path(&symlink_dir.join(&symlink.target));
          if comps.peek().is_none() {
            return Ok(LookupUntilSymlinkEntry::Done(
              LookupNoFollowEntry::Symlink {
                current_path,
                target_path,
                entry: symlink,
              },
            ));
          } else {
            let resolved_path = target_path.join(comps.collect::<PathBuf>());
            return Ok(LookupUntilSymlinkEntry::MidPathSymlink {
              target_path,
              resolved_path,
            });
          }
        }
      }
    }

    Ok(LookupUntilSymlinkEntry::Done(
      LookupNoFollowEntry::NotFound(final_path.into_iter().collect()),
    ))
  }

  fn find_directory_mut<'a>(
    &'a mut self,
    path: &Path,
    create_mode: Option<u32>,
  ) -> Result<&'a mut Directory> {
    // ran into a lot of issues with the borrow checker... recommendation was to
    // resolve symlinks first then resolve the path
    let path = match self.lookup_entry_detail(path)? {
      LookupEntry::Found(path, _) => path,
      LookupEntry::NotFound(path) => path,
    };

    let time = self.time_now();
    let mut comps = path.components().peekable();
    if comps.peek().is_none() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }

    let mut entries = &mut self.system_root;
    while let Some(comp) = comps.next() {
      let comp = match comp {
        Component::RootDir => Cow::Borrowed(""),
        Component::Prefix(component) => {
          let component = component.as_os_str().to_string_lossy();
          comps.next();
          component
        }
        component => component.as_os_str().to_string_lossy(),
      };
      let pos = match entries.binary_search_by(|e| e.name().cmp(&comp)) {
        Ok(p) => p,
        Err(insert_pos) => {
          if let Some(mode) = create_mode {
            let new_dir = Directory {
              name: comp.into_owned(),
              inner: RwLock::new(DirectoryInner {
                accessed: time,
                changed: time,
                created: time,
                modified: time,
                mode,
              }),
              entries: vec![],
            };
            entries.insert(insert_pos, DirectoryEntry::Directory(new_dir));
            insert_pos
          } else {
            return Err(Error::new(ErrorKind::NotFound, "Path not found"));
          }
        }
      };

      match &mut entries[pos] {
        DirectoryEntry::Directory(dir) => {
          if comps.peek().is_none() {
            return Ok(dir);
          } else {
            entries = &mut dir.entries;
          }
        }
        DirectoryEntry::File(_) | DirectoryEntry::Symlink { .. } => {
          if create_mode.is_some() && comps.peek().is_none() {
            return Err(Error::new(
              ErrorKind::AlreadyExists,
              "Path already exists and is not a directory",
            ));
          }
          return Err(Error::new(
            ErrorKind::Other,
            "Path leads into a file or symlink",
          ));
        }
      }
    }

    Err(Error::new(ErrorKind::NotFound, "Path not found"))
  }
}

/// An in-memory system implementation useful for testing.
///
/// This is extremely untested and sloppily implemented. Use with extreme caution
/// and only for testing. You will encounter bugs. Please submit fixes. I implemented
/// this lazily and quickly.
#[derive(Debug, Clone)]
pub struct InMemorySys(Arc<RwLock<InMemorySysInner>>);

impl Default for InMemorySys {
  fn default() -> Self {
    Self(Arc::new(RwLock::new(InMemorySysInner {
      envs: Default::default(),
      system_root: vec![],
      cwd: PathBuf::from("/"),
      thread_sleep_enabled: true,
      random_seed: None,
      #[cfg(any(not(feature = "getrandom"), target_arch = "wasm32"))]
      fallback_random_state: 0,
      time: None,
      umask: 0o666,
    })))
  }
}

impl InMemorySys {
  pub fn new_with_cwd(cwd: impl AsRef<Path>) -> Self {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all(cwd.as_ref()).unwrap();
    sys.env_set_current_dir(cwd.as_ref()).unwrap();
    sys
  }

  pub fn set_seed(&self, seed: Option<u64>) {
    self.0.write().random_seed = seed;
  }

  pub fn set_time(&self, time: Option<SystemTime>) {
    self.0.write().time = time;
  }

  /// Makes thread sleeping a no-op.
  pub fn disable_thread_sleep(&self) {
    self.0.write().thread_sleep_enabled = false;
  }

  pub fn fs_insert(&self, path: impl AsRef<Path>, data: impl AsRef<[u8]>) {
    let abs_path = self.0.read().to_absolute_path(path.as_ref());
    self.fs_create_dir_all(abs_path.parent().unwrap()).unwrap();
    self.fs_write(&abs_path, data).unwrap();
  }

  /// Helper method for inserting json into the in-memory file system.
  #[cfg(feature = "serde_json")]
  pub fn fs_insert_json(
    &self,
    path: impl AsRef<Path>,
    json: serde_json::Value,
  ) {
    let abs_path = self.0.read().to_absolute_path(path.as_ref());
    self.fs_create_dir_all(abs_path.parent().unwrap()).unwrap();
    self
      .fs_write(&abs_path, serde_json::to_string(&json).unwrap())
      .unwrap();
  }
}

impl EnvCurrentDir for InMemorySys {
  fn env_current_dir(&self) -> std::io::Result<PathBuf> {
    Ok(self.0.read().cwd.clone())
  }
}

impl BaseEnvSetCurrentDir for InMemorySys {
  fn base_env_set_current_dir(&self, path: &Path) -> std::io::Result<()> {
    let mut inner = self.0.write();
    let abs_path = inner.to_absolute_path(path);
    let (resolved_path, entry) = inner.lookup_entry(&abs_path)?;
    if !entry.file_type().is_dir() {
      return Err(Error::new(
        ErrorKind::NotADirectory,
        format!("'{}' is not a directory", resolved_path.display()),
      ));
    }
    inner.cwd = resolved_path;
    Ok(())
  }
}

impl BaseEnvVar for InMemorySys {
  fn base_env_var_os(&self, key: &OsStr) -> Option<OsString> {
    self.0.read().envs.get(key).cloned()
  }
}

impl EnvVars for InMemorySys {
  type EnvVarsOs = std::collections::hash_map::IntoIter<OsString, OsString>;

  fn env_vars_os(&self) -> Self::EnvVarsOs {
    self.0.read().envs.clone().into_iter()
  }
}

impl BaseEnvRemoveVar for InMemorySys {
  fn base_env_remove_var(&self, key: &OsStr) {
    self.0.write().envs.remove(key);
  }
}

impl BaseEnvSetVar for InMemorySys {
  fn base_env_set_var(&self, key: &OsStr, value: &OsStr) {
    self
      .0
      .write()
      .envs
      .insert(key.to_os_string(), value.to_os_string());
  }
}

impl EnvCacheDir for InMemorySys {
  fn env_cache_dir(&self) -> Option<PathBuf> {
    self.env_home_dir().map(|h| h.join(".cache"))
  }
}

impl EnvHomeDir for InMemorySys {
  fn env_home_dir(&self) -> Option<PathBuf> {
    self.env_var("HOME").ok().map(PathBuf::from)
  }
}

impl EnvProgramsDir for InMemorySys {
  fn env_programs_dir(&self) -> Option<PathBuf> {
    if cfg!(windows) {
      self
        .env_var_path("LOCALAPPDATA")
        .map(|dir| dir.join("Programs"))
    } else {
      None
    }
  }
}

impl EnvTempDir for InMemorySys {
  fn env_temp_dir(&self) -> std::io::Result<PathBuf> {
    let inner = self.0.read();
    if let Some(first_dir) = inner.system_root.first() {
      let name = first_dir.name();
      let path = if name.is_empty() {
        PathBuf::from("/tmp")
      } else {
        PathBuf::from(format!("{name}{}tmp", std::path::MAIN_SEPARATOR))
      };
      Ok(path)
    } else {
      Err(std::io::Error::new(ErrorKind::Other, "Create a root for the InMemorySys file system before getting the temp dir."))
    }
  }
}

impl EnvUmask for InMemorySys {
  fn env_umask(&self) -> std::io::Result<u32> {
    Ok(self.0.read().umask)
  }
}

impl EnvSetUmask for InMemorySys {
  fn env_set_umask(&self, umask: u32) -> std::io::Result<u32> {
    let mut inner = self.0.write();
    let old = inner.umask;
    inner.umask = umask;
    Ok(old)
  }
}

// File System

impl BaseFsCanonicalize for InMemorySys {
  fn base_fs_canonicalize(&self, path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "No such file or directory"));
    }
    let inner = self.0.read();
    let path = inner.to_absolute_path(path);
    let (path, _) = inner.lookup_entry(&path)?;
    Ok(path)
  }
}

impl BaseFsChown for InMemorySys {
  fn base_fs_chown(
    &self,
    _path: &Path,
    _uid: Option<u32>,
    _gid: Option<u32>,
  ) -> Result<()> {
    Err(Error::new(
      ErrorKind::Other,
      "chown is not supported on this platform",
    ))
  }
}

impl BaseFsSymlinkChown for InMemorySys {
  fn base_fs_symlink_chown(
    &self,
    _path: &Path,
    _uid: Option<u32>,
    _gid: Option<u32>,
  ) -> Result<()> {
    Err(Error::new(
      ErrorKind::Other,
      "lchown is not supported on this platform",
    ))
  }
}

impl BaseFsCopy for InMemorySys {
  fn base_fs_copy(&self, from: &Path, to: &Path) -> Result<u64> {
    let data = self.fs_read(from)?;
    let len = data.len();
    self.fs_write(to, data)?;
    Ok(len as u64)
  }
}

impl BaseFsCloneFile for InMemorySys {
  fn base_fs_clone_file(&self, from: &Path, to: &Path) -> Result<()> {
    self.base_fs_copy(from, to).map(|_| ())
  }
}

impl BaseFsCreateDir for InMemorySys {
  fn base_fs_create_dir(
    &self,
    path: &Path,
    options: &CreateDirOptions,
  ) -> Result<()> {
    let mut inner = self.0.write();
    let abs = inner.to_absolute_path(path);
    if abs.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }
    let mode = options.mode.unwrap_or(0o755);
    if options.recursive {
      let mut current = Cow::Borrowed(abs.as_path());
      let mut followed_count = 0;
      loop {
        match inner.lookup_entry_detail_until_symlink(&current)? {
          LookupUntilSymlinkEntry::MidPathSymlink {
            target_path,
            resolved_path,
          } => {
            followed_count += 1;
            if followed_count > MAX_MID_PATH_SYMLINKS {
              return Err(Error::new(
                ErrorKind::Other,
                format!(
                  "Symlink loop detected resolving '{}'",
                  current.display()
                ),
              ));
            }
            // do not materialize missing directories through a dangling symlink
            match inner.lookup_entry_detail(&target_path)? {
              LookupEntry::Found(_, DirectoryEntry::Directory(_)) => {}
              _ => {
                return Err(Error::new(
                  ErrorKind::AlreadyExists,
                  "Path already exists and is not a directory",
                ));
              }
            }
            current = Cow::Owned(resolved_path);
          }
          LookupUntilSymlinkEntry::Done(LookupNoFollowEntry::Found(
            _,
            DirectoryEntry::Directory(_),
          )) => {
            return Ok(());
          }
          LookupUntilSymlinkEntry::Done(LookupNoFollowEntry::Found(_, _)) => {
            return Err(Error::new(
              ErrorKind::AlreadyExists,
              "Path already exists and is not a directory",
            ));
          }
          LookupUntilSymlinkEntry::Done(LookupNoFollowEntry::Symlink {
            target_path,
            ..
          }) => match inner.lookup_entry_detail(&target_path)? {
            LookupEntry::Found(_, DirectoryEntry::Directory(_)) => {
              return Ok(());
            }
            _ => {
              return Err(Error::new(
                ErrorKind::AlreadyExists,
                "Path already exists and is not a directory",
              ));
            }
          },
          LookupUntilSymlinkEntry::Done(LookupNoFollowEntry::NotFound(
            resolved_path,
          )) => {
            inner.find_directory_mut(&resolved_path, Some(mode))?;
            return Ok(());
          }
        }
      }
    }

    let resolved_path = match inner.lookup_entry_detail_no_follow(&abs)? {
      LookupNoFollowEntry::Found(_, _)
      | LookupNoFollowEntry::Symlink { .. } => {
        return Err(Error::new(
          ErrorKind::AlreadyExists,
          "Directory or file already exists",
        ));
      }
      LookupNoFollowEntry::NotFound(resolved_path) => resolved_path,
    };

    let Some(parent_path) = resolved_path.parent() else {
      // creating a root directory itself (ex. "/" or "C:\")
      inner.find_directory_mut(&resolved_path, Some(mode))?;
      return Ok(());
    };
    let dir_name = match resolved_path.file_name() {
      Some(n) => n.to_string_lossy().into_owned(),
      None => {
        return Err(Error::new(ErrorKind::Other, "Invalid directory path"));
      }
    };
    // lazily materialize the filesystem root so non-recursive creation directly
    // under "/" (or "C:\") succeeds on a default InMemorySys
    let parent_create_mode = if parent_path.parent().is_none() {
      Some(0o755)
    } else {
      None
    };
    let time = inner.time_now();
    let parent = inner.find_directory_mut(parent_path, parent_create_mode)?;
    match parent.entries.binary_search_by(|e| e.name().cmp(&dir_name)) {
      Ok(_) => Err(Error::new(
        ErrorKind::AlreadyExists,
        "Directory or file already exists",
      )),
      Err(insert_pos) => {
        let new_dir = Directory {
          name: dir_name,
          inner: RwLock::new(DirectoryInner {
            accessed: time,
            changed: time,
            created: time,
            modified: time,
            mode,
          }),
          entries: vec![],
        };
        parent
          .entries
          .insert(insert_pos, DirectoryEntry::Directory(new_dir));
        Ok(())
      }
    }
  }
}

impl BaseFsHardLink for InMemorySys {
  fn base_fs_hard_link(&self, src: &Path, dst: &Path) -> Result<()> {
    let mut inner = self.0.write();
    let src = inner.to_absolute_path(src);
    let dst = inner.to_absolute_path(dst);
    let file_inner = {
      let (_, entry) = inner.lookup_entry(&src)?;
      match entry {
        DirectoryEntry::File(file) => file.inner.clone(),
        DirectoryEntry::Directory(_) | DirectoryEntry::Symlink(_) => {
          return Err(Error::new(
            ErrorKind::Other,
            "Cannot hard link directories or symlinks",
          ));
        }
      }
    };

    let dst = match inner.lookup_entry_detail_no_follow(&dst)? {
      LookupNoFollowEntry::Found(_, _)
      | LookupNoFollowEntry::Symlink { .. } => {
        return Err(Error::new(
          ErrorKind::AlreadyExists,
          "Destination already exists",
        ));
      }
      LookupNoFollowEntry::NotFound(dst) => dst,
    };

    let parent_path = match dst.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot hard link to root or invalid path",
        ));
      }
    };
    let file_name = match dst.file_name() {
      Some(n) => n.to_string_lossy().into_owned(),
      None => {
        return Err(Error::new(
          ErrorKind::Other,
          "No destination file name found",
        ));
      }
    };

    let parent = inner.find_directory_mut(parent_path, None)?;
    match parent
      .entries
      .binary_search_by(|e| e.name().cmp(&file_name))
    {
      Ok(_) => Err(Error::new(
        ErrorKind::AlreadyExists,
        "Destination already exists",
      )),
      Err(insert_pos) => {
        parent.entries.insert(
          insert_pos,
          DirectoryEntry::File(File {
            name: file_name,
            inner: file_inner,
          }),
        );
        Ok(())
      }
    }
  }
}

impl BaseFsCreateJunction for InMemorySys {
  fn base_fs_create_junction(
    &self,
    _original: &Path,
    _junction: &Path,
  ) -> io::Result<()> {
    Err(std::io::Error::new(
      ErrorKind::Unsupported,
      "Junctions are not supported in an in-memory sys.",
    ))
  }
}

#[derive(Debug, Clone)]
pub struct InMemoryMetadata {
  file_type: FileType,
  len: u64,
  accessed: SystemTime,
  changed: SystemTime,
  created: SystemTime,
  modified: SystemTime,
  mode: u32,
}

macro_rules! not_supported_metadata_prop {
  ($id:ident, $type:ident) => {
    #[inline]
    fn $id(&self) -> Result<$type> {
      Err(Error::new(
        ErrorKind::Unsupported,
        concat!(stringify!($id), " is not supported on this platform"),
      ))
    }
  };
}

impl FsMetadataValue for InMemoryMetadata {
  #[inline]
  fn file_type(&self) -> FileType {
    self.file_type
  }

  #[inline]
  fn len(&self) -> u64 {
    self.len
  }

  #[inline]
  fn accessed(&self) -> Result<SystemTime> {
    Ok(self.accessed)
  }

  #[inline]
  fn changed(&self) -> Result<SystemTime> {
    Ok(self.changed)
  }

  #[inline]
  fn created(&self) -> Result<SystemTime> {
    Ok(self.created)
  }

  #[inline]
  fn modified(&self) -> Result<SystemTime> {
    Ok(self.modified)
  }

  #[inline]
  fn mode(&self) -> Result<u32> {
    Ok(self.mode)
  }

  not_supported_metadata_prop!(dev, u64);
  not_supported_metadata_prop!(ino, u64);
  not_supported_metadata_prop!(nlink, u64);
  not_supported_metadata_prop!(uid, u32);
  not_supported_metadata_prop!(gid, u32);
  not_supported_metadata_prop!(rdev, u64);
  not_supported_metadata_prop!(blksize, u64);
  not_supported_metadata_prop!(blocks, u64);
  not_supported_metadata_prop!(is_block_device, bool);
  not_supported_metadata_prop!(is_char_device, bool);
  not_supported_metadata_prop!(is_fifo, bool);
  not_supported_metadata_prop!(is_socket, bool);
  not_supported_metadata_prop!(file_attributes, u32);
}

impl BaseFsMetadata for InMemorySys {
  type Metadata = InMemoryMetadata;

  fn base_fs_metadata(&self, path: &Path) -> std::io::Result<InMemoryMetadata> {
    let inner = self.0.read();
    let path = inner.to_absolute_path(path);
    let (_, entry) = inner.lookup_entry(&path)?;
    Ok(InMemoryMetadata {
      file_type: entry.file_type(),
      len: entry.len(),
      accessed: entry.accessed(),
      changed: entry.changed(),
      created: entry.created(),
      modified: entry.modified(),
      mode: entry.mode(),
    })
  }

  fn base_fs_symlink_metadata(
    &self,
    path: &Path,
  ) -> std::io::Result<InMemoryMetadata> {
    let inner = self.0.read();
    let path = inner.to_absolute_path(path);
    let detail = inner.lookup_entry_detail_no_follow(&path)?;
    match detail {
      LookupNoFollowEntry::NotFound(path) => Err(Error::new(
        ErrorKind::NotFound,
        format!("Path not found: '{}'", path.display()),
      )),
      LookupNoFollowEntry::Symlink { entry, .. } => {
        let inner = entry.inner.read();
        Ok(InMemoryMetadata {
          file_type: FileType::Symlink,
          len: 0,
          accessed: inner.accessed,
          changed: inner.changed,
          created: inner.created,
          modified: inner.modified,
          mode: inner.mode,
        })
      }
      LookupNoFollowEntry::Found(_, entry) => Ok(InMemoryMetadata {
        file_type: entry.file_type(),
        len: entry.len(),
        accessed: entry.accessed(),
        changed: entry.changed(),
        created: entry.created(),
        modified: entry.modified(),
        mode: entry.mode(),
      }),
    }
  }
}

impl BaseFsOpen for InMemorySys {
  type File = InMemoryFile;

  fn base_fs_open(
    &self,
    path: &Path,
    options: &OpenOptions,
  ) -> std::io::Result<InMemoryFile> {
    let mut inner = self.0.write();
    let time_now = inner.time_now();
    let umask = inner.umask;
    let path = inner.to_absolute_path(path);
    let path = if options.create_new {
      // create_new must reject any existing entry, including dangling symlinks
      match inner.lookup_entry_detail_no_follow(&path)? {
        LookupNoFollowEntry::Found(_, _)
        | LookupNoFollowEntry::Symlink { .. } => {
          return Err(Error::new(
            ErrorKind::AlreadyExists,
            "File already exists (create_new=true)",
          ));
        }
        LookupNoFollowEntry::NotFound(path) => path,
      }
    } else {
      // follow symlinks
      match inner.lookup_entry_detail(&path)? {
        LookupEntry::Found(path, _) | LookupEntry::NotFound(path) => path,
      }
    };

    // Edge case: If `parent()` is None, path might be root or invalid
    // The minimal fix is to check for that scenario
    let parent_path = match path.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot open root or invalid path",
        ));
      }
    };

    let parent = inner.find_directory_mut(parent_path, None)?;
    let file_name = match path.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(ErrorKind::Other, "No file name found"));
      }
    };

    match parent
      .entries
      .binary_search_by(|e| e.name().cmp(&file_name))
    {
      Ok(pos) => match &mut parent.entries[pos] {
        DirectoryEntry::File(f) => {
          if options.truncate {
            let mut fi = f.inner.write();
            fi.data.clear();
            fi.modified = time_now;
          }
          Ok(InMemoryFile {
            sys: self.clone(),
            inner: f.inner.clone(),
            pos: 0,
            append: options.append,
          })
        }
        _ => Err(Error::new(ErrorKind::Other, "Path is not a file")),
      },
      Err(insert_pos) => {
        if !options.create && !options.create_new {
          return Err(Error::new(ErrorKind::NotFound, "File not found"));
        }
        let new_file = File {
          name: file_name.into_owned(),
          inner: Arc::new(RwLock::new(FileInner {
            accessed: time_now,
            changed: time_now,
            created: time_now,
            modified: time_now,
            data: vec![],
            mode: options.mode.unwrap_or(umask),
          })),
        };
        let result = InMemoryFile {
          sys: self.clone(),
          inner: new_file.inner.clone(),
          pos: 0,
          append: options.append,
        };
        parent
          .entries
          .insert(insert_pos, DirectoryEntry::File(new_file));
        Ok(result)
      }
    }
  }
}

impl BaseFsRead for InMemorySys {
  fn base_fs_read(&self, path: &Path) -> std::io::Result<Cow<'static, [u8]>> {
    let arc_file = self.fs_open(path, &OpenOptions::new_read())?;
    let inner = arc_file.inner.read();
    Ok(Cow::Owned(inner.data.clone()))
  }
}

impl BaseFsReadDir for InMemorySys {
  type ReadDirEntry = InMemoryDirEntry;

  fn base_fs_read_dir(
    &self,
    path: &Path,
  ) -> std::io::Result<
    Box<dyn Iterator<Item = std::io::Result<Self::ReadDirEntry>>>,
  > {
    let inner = self.0.read();
    let abs_path = inner.to_absolute_path(path);

    let (_, entry) = inner.lookup_entry(&abs_path)?;
    match entry {
      DirectoryEntry::Directory(dir) => Ok(Box::new(
        dir
          .entries
          .iter()
          .map(|entry| Ok(InMemoryDirEntry::new(path, entry)))
          .collect::<Vec<_>>()
          .into_iter(),
      )),
      _ => Err(std::io::Error::new(
        std::io::ErrorKind::Other,
        "Path is not a directory",
      )),
    }
  }
}

impl BaseFsReadLink for InMemorySys {
  fn base_fs_read_link(&self, path: &Path) -> io::Result<PathBuf> {
    let inner = self.0.read();
    let path = inner.to_absolute_path(path);
    let detail = inner.lookup_entry_detail_no_follow(&path)?;
    match detail {
      LookupNoFollowEntry::NotFound(path) => Err(Error::new(
        ErrorKind::NotFound,
        format!("Path not found: '{}'", path.display()),
      )),
      LookupNoFollowEntry::Found { .. } => Err(Error::new(
        ErrorKind::InvalidInput,
        format!("Path is not a symlink: '{}'", path.display()),
      )),
      LookupNoFollowEntry::Symlink { entry, .. } => Ok(entry.target.clone()),
    }
  }
}

#[derive(Debug)]
pub struct InMemoryDirEntry {
  name: String,
  path: PathBuf,
  file_type: FileType,
  len: u64,
  accessed: SystemTime,
  created: SystemTime,
  changed: SystemTime,
  modified: SystemTime,
  mode: u32,
}

impl InMemoryDirEntry {
  fn new(initial_path: &Path, entry: &DirectoryEntry) -> Self {
    Self {
      name: entry.name().to_string(),
      path: initial_path.join(entry.name()),
      file_type: entry.file_type(),
      len: entry.len(),
      accessed: entry.accessed(),
      changed: entry.changed(),
      created: entry.created(),
      modified: entry.modified(),
      mode: entry.mode(),
    }
  }
}

impl FsDirEntry for InMemoryDirEntry {
  type Metadata = InMemoryMetadata;

  fn file_name(&self) -> std::borrow::Cow<'_, std::ffi::OsStr> {
    std::borrow::Cow::Owned(self.name.clone().into())
  }

  fn file_type(&self) -> std::io::Result<FileType> {
    Ok(self.file_type)
  }

  fn metadata(&self) -> std::io::Result<Self::Metadata> {
    Ok(InMemoryMetadata {
      file_type: self.file_type,
      len: self.len,
      accessed: self.accessed,
      created: self.created,
      changed: self.changed,
      modified: self.modified,
      mode: self.mode,
    })
  }

  fn path(&self) -> std::borrow::Cow<'_, std::path::Path> {
    std::borrow::Cow::Borrowed(self.path.as_ref())
  }
}

impl BaseFsRemoveDir for InMemorySys {
  fn base_fs_remove_dir(&self, path: &Path) -> io::Result<()> {
    let mut inner = self.0.write();
    let abs_path = inner.to_absolute_path(path);
    if abs_path.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }
    let parent_path = match abs_path.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot remove root or invalid path",
        ));
      }
    };
    let parent = inner.find_directory_mut(parent_path, None)?;
    let dir_name = match abs_path.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(ErrorKind::Other, "Directory not found"));
      }
    };

    match parent.entries.binary_search_by(|e| e.name().cmp(&dir_name)) {
      Ok(pos) => match &parent.entries[pos] {
        DirectoryEntry::Directory(dir) => {
          if !dir.entries.is_empty() {
            return Err(Error::new(ErrorKind::Other, "Directory is not empty"));
          }
          parent.entries.remove(pos);
          Ok(())
        }
        _ => Err(Error::new(ErrorKind::Other, "Not a directory")),
      },
      Err(_) => Err(Error::new(ErrorKind::NotFound, "Directory not found")),
    }
  }
}

impl BaseFsRemoveDirAll for InMemorySys {
  fn base_fs_remove_dir_all(&self, path: &Path) -> io::Result<()> {
    let mut inner = self.0.write();
    let abs_path = inner.to_absolute_path(path);
    if abs_path.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }
    let parent_path = match abs_path.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot remove root or invalid path",
        ));
      }
    };
    let parent = inner.find_directory_mut(parent_path, None)?;
    let dir_name = match abs_path.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Ok(()); // previously deleted
      }
    };

    match parent.entries.binary_search_by(|e| e.name().cmp(&dir_name)) {
      Ok(pos) => match &parent.entries[pos] {
        DirectoryEntry::Directory(_) => {
          parent.entries.remove(pos);
          Ok(())
        }
        _ => Err(Error::new(ErrorKind::Other, "Not a directory")),
      },
      Err(_) => Ok(()), // previously deleted
    }
  }
}

impl BaseFsRemoveFile for InMemorySys {
  fn base_fs_remove_file(&self, path: &Path) -> std::io::Result<()> {
    let mut inner = self.0.write();
    let path = inner.to_absolute_path(path);
    if path.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }
    let parent_path = match path.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot remove root or invalid path",
        ));
      }
    };
    let parent = inner.find_directory_mut(parent_path, None)?;
    let file_name = match path.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(ErrorKind::Other, "No file name found"));
      }
    };

    match parent
      .entries
      .binary_search_by(|e| e.name().cmp(&file_name))
    {
      Ok(pos) => match &parent.entries[pos] {
        DirectoryEntry::File(_) | DirectoryEntry::Symlink(_) => {
          parent.entries.remove(pos);
          Ok(())
        }
        DirectoryEntry::Directory(_) => {
          Err(Error::new(ErrorKind::Other, "Not a file"))
        }
      },
      Err(_) => Err(Error::new(ErrorKind::NotFound, "File not found")),
    }
  }
}

impl BaseFsRename for InMemorySys {
  fn base_fs_rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    let mut inner = self.0.write();
    let from = inner.to_absolute_path(from);
    let to = inner.to_absolute_path(to);
    if from.as_os_str().is_empty() || to.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }

    // gather source/destination kinds up front without following final symlinks
    // so we can validate without having to roll back a partial mutation
    let (resolved_from, source_is_dir) =
      match inner.lookup_entry_detail_no_follow(&from)? {
        LookupNoFollowEntry::Found(resolved, entry) => {
          (resolved, matches!(entry, DirectoryEntry::Directory(_)))
        }
        LookupNoFollowEntry::Symlink { current_path, .. } => {
          (current_path, false)
        }
        LookupNoFollowEntry::NotFound(_) => {
          return Err(Error::new(ErrorKind::NotFound, "Source not found"));
        }
      };

    let (resolved_to, dest_state) =
      match inner.lookup_entry_detail_no_follow(&to)? {
        LookupNoFollowEntry::Found(resolved, entry) => {
          let is_dir = matches!(entry, DirectoryEntry::Directory(_));
          let dir_empty = match entry {
            DirectoryEntry::Directory(d) => d.entries.is_empty(),
            _ => false,
          };
          (resolved, Some((is_dir, dir_empty)))
        }
        LookupNoFollowEntry::Symlink { current_path, .. } => {
          (current_path, Some((false, false)))
        }
        LookupNoFollowEntry::NotFound(resolved) => (resolved, None),
      };

    if resolved_from == resolved_to {
      return Ok(());
    }

    let from_parent_path = match resolved_from.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot rename root or invalid path",
        ));
      }
    };
    let from_file_name = match resolved_from.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(ErrorKind::Other, "No source file name found"));
      }
    };
    let to_parent_path = match resolved_to.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot rename to root or invalid path",
        ));
      }
    };
    let to_file_name = match resolved_to.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(
          ErrorKind::Other,
          "No destination file name found",
        ));
      }
    };

    // prevent moving a directory into itself or one of its descendants
    if source_is_dir && resolved_to.starts_with(&resolved_from) {
      return Err(Error::new(
        ErrorKind::Other,
        "Cannot rename a directory into itself or a subdirectory",
      ));
    }

    if let Some((dest_is_dir, dest_dir_empty)) = dest_state {
      if source_is_dir && !dest_is_dir {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot overwrite a non-directory with a directory",
        ));
      }
      if !source_is_dir && dest_is_dir {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot overwrite a directory with a non-directory",
        ));
      }
      if dest_is_dir && !dest_dir_empty {
        return Err(Error::new(
          ErrorKind::AlreadyExists,
          "Destination directory is not empty",
        ));
      }
    }

    // verify destination parent exists before mutating the source parent
    inner.find_directory_mut(to_parent_path, None)?;

    // remove the source entry
    let from_parent = inner.find_directory_mut(from_parent_path, None)?;
    let from_idx = match from_parent
      .entries
      .binary_search_by(|e| e.name().cmp(&from_file_name))
    {
      Ok(pos) => pos,
      Err(_) => {
        return Err(Error::new(ErrorKind::NotFound, "Source not found"));
      }
    };
    let mut entry = from_parent.entries.remove(from_idx);

    // insert into the destination parent, replacing any existing entry
    let to_parent = inner.find_directory_mut(to_parent_path, None)?;
    let pos = to_parent
      .entries
      .binary_search_by(|e| e.name().cmp(&to_file_name));
    set_entry_name(&mut entry, to_file_name.into_owned());
    match pos {
      Ok(pos) => {
        to_parent.entries[pos] = entry;
      }
      Err(insert_pos) => {
        to_parent.entries.insert(insert_pos, entry);
      }
    }

    Ok(())
  }
}

fn set_entry_name(entry: &mut DirectoryEntry, name: String) {
  match entry {
    DirectoryEntry::File(f) => f.name = name,
    DirectoryEntry::Directory(d) => d.name = name,
    DirectoryEntry::Symlink(s) => s.name = name,
  }
}

impl BaseFsSetFileTimes for InMemorySys {
  fn base_fs_set_file_times(
    &self,
    path: &Path,
    atime: SystemTime,
    mtime: SystemTime,
  ) -> io::Result<()> {
    let inner = self.0.read();
    let changed = inner.time_now();
    let path = inner.to_absolute_path(path);
    let entry = inner.lookup_entry_detail(&path)?;
    match entry {
      LookupEntry::NotFound(path_buf) => Err(Error::new(
        ErrorKind::NotFound,
        format!("Path not found: '{}'", path_buf.display()),
      )),
      LookupEntry::Found(_, directory_entry) => {
        directory_entry.set_filetimes(atime, mtime, changed);
        Ok(())
      }
    }
  }
}

impl BaseFsSetSymlinkFileTimes for InMemorySys {
  fn base_fs_set_symlink_file_times(
    &self,
    path: &Path,
    atime: SystemTime,
    mtime: SystemTime,
  ) -> io::Result<()> {
    let inner = self.0.read();
    let changed = inner.time_now();
    let path = inner.to_absolute_path(path);
    let entry = inner.lookup_entry_detail_no_follow(&path)?;
    match entry {
      LookupNoFollowEntry::Symlink { entry, .. } => {
        let mut inner = entry.inner.write();
        inner.accessed = atime;
        inner.changed = changed;
        inner.modified = mtime;
        Ok(())
      }
      LookupNoFollowEntry::NotFound(path) => Err(Error::new(
        ErrorKind::NotFound,
        format!("Path not found: '{}'", path.display()),
      )),
      LookupNoFollowEntry::Found(_, directory_entry) => {
        directory_entry.set_filetimes(atime, mtime, changed);
        Ok(())
      }
    }
  }
}

impl BaseFsSetPermissions for InMemorySys {
  fn base_fs_set_permissions(
    &self,
    path: &Path,
    mode: u32,
  ) -> std::io::Result<()> {
    let inner = self.0.read();
    let path = inner.to_absolute_path(path);
    let (_, entry) = inner.lookup_entry(&path)?;

    match entry {
      DirectoryEntry::File(f) => {
        let mut inner = f.inner.write();
        inner.mode = mode;
      }
      DirectoryEntry::Directory(d) => {
        let mut inner = d.inner.write();
        inner.mode = mode;
      }
      DirectoryEntry::Symlink(s) => {
        let mut inner = s.inner.write();
        inner.mode = mode;
      }
    }
    Ok(())
  }
}

impl BaseFsSymlinkDir for InMemorySys {
  fn base_fs_symlink_dir(
    &self,
    original: &Path,
    link: &Path,
  ) -> std::io::Result<()> {
    self.base_fs_symlink_file(original, link)
  }
}

impl BaseFsSymlinkFile for InMemorySys {
  fn base_fs_symlink_file(
    &self,
    original: &Path,
    link: &Path,
  ) -> std::io::Result<()> {
    let mut inner = self.0.write();
    let time = inner.time_now();
    let link = inner.to_absolute_path(link);
    if link.as_os_str().is_empty() {
      return Err(Error::new(ErrorKind::NotFound, "Empty path"));
    }
    let parent_path = match link.parent() {
      Some(p) if !p.as_os_str().is_empty() => p,
      _ => {
        return Err(Error::new(
          ErrorKind::Other,
          "Cannot create symlink at root or invalid path",
        ));
      }
    };
    let file_name = match link.file_name() {
      Some(n) => n.to_string_lossy(),
      None => {
        return Err(Error::new(ErrorKind::Other, "No symlink name found"));
      }
    };
    let parent = inner.find_directory_mut(parent_path, None)?;
    match parent
      .entries
      .binary_search_by(|e| e.name().cmp(&file_name))
    {
      Ok(overwrite_pos) => {
        match &parent.entries[overwrite_pos] {
          DirectoryEntry::Directory(directory) => {
            return Err(Error::new(
              ErrorKind::AlreadyExists,
              format!("Directory already exists: '{}'", directory.name),
            ));
          }
          DirectoryEntry::File(_) | DirectoryEntry::Symlink(_) => {
            // do nothing
          }
        }

        parent.entries[overwrite_pos] = DirectoryEntry::Symlink(Symlink {
          name: file_name.into_owned(),
          target: original.to_path_buf(),
          inner: RwLock::new(SymlinkInner {
            accessed: time,
            changed: time,
            created: time,
            modified: time,
            mode: 0o777,
          }),
        });
        Ok(())
      }
      Err(insert_index) => {
        parent.entries.insert(
          insert_index,
          DirectoryEntry::Symlink(Symlink {
            name: file_name.into_owned(),
            target: original.to_path_buf(),
            inner: RwLock::new(SymlinkInner {
              accessed: time,
              changed: time,
              created: time,
              modified: time,
              mode: 0o777,
            }),
          }),
        );
        Ok(())
      }
    }
  }
}

impl BaseFsWrite for InMemorySys {
  fn base_fs_write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
    let opts = OpenOptions {
      write: true,
      create: true,
      truncate: true,
      append: false,
      read: false,
      create_new: false,
      ..Default::default()
    };
    let time_now = self.sys_time_now();
    let file = self.fs_open(path, &opts)?;
    let mut inner = file.inner.write();
    inner.data.clear();
    inner.data.extend_from_slice(data.as_ref());
    inner.modified = time_now;
    Ok(())
  }
}

// File System File

impl FsFileAsRaw for InMemoryFile {
  #[cfg(windows)]
  #[inline]
  fn fs_file_as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
    None
  }

  #[cfg(unix)]
  #[inline]
  fn fs_file_as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
    None
  }
}

impl FsFileLock for InMemoryFile {
  #[inline]
  fn fs_file_lock(&mut self, _mode: FsFileLockMode) -> io::Result<()> {
    Ok(())
  }
  #[inline]
  fn fs_file_try_lock(&mut self, _mode: FsFileLockMode) -> io::Result<()> {
    Ok(())
  }
  #[inline]
  fn fs_file_unlock(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl FsFileIsTerminal for InMemoryFile {
  #[inline]
  fn fs_file_is_terminal(&self) -> bool {
    false
  }
}

impl FsFileSetLen for InMemoryFile {
  fn fs_file_set_len(&mut self, size: u64) -> std::io::Result<()> {
    let size = isize::try_from(size).map(|s| s as usize).map_err(|_| {
      Error::new(ErrorKind::InvalidInput, "File size exceeds isize::MAX")
    })?;
    let time = self.sys.sys_time_now();
    let mut inner = self.inner.write();
    if size > inner.data.len() {
      let additional = size - inner.data.len();
      inner.data.try_reserve_exact(additional).map_err(|_| {
        Error::new(ErrorKind::OutOfMemory, "Failed to allocate file buffer")
      })?;
    }
    inner.data.resize(size, 0);
    inner.modified = time;
    Ok(())
  }
}

impl FsFileMetadata for InMemoryFile {
  fn fs_file_metadata(&self) -> std::io::Result<BoxedFsMetadataValue> {
    let inner = self.inner.read();
    Ok(BoxedFsMetadataValue::new(InMemoryMetadata {
      file_type: FileType::File,
      len: inner.data.len() as u64,
      accessed: inner.accessed,
      changed: inner.changed,
      created: inner.created,
      modified: inner.modified,
      mode: inner.mode,
    }))
  }
}

impl FsFileSetPermissions for InMemoryFile {
  fn fs_file_set_permissions(&mut self, mode: u32) -> std::io::Result<()> {
    let mut inner = self.inner.write();
    inner.mode = mode;
    Ok(())
  }
}

impl FsFileSetTimes for InMemoryFile {
  fn fs_file_set_times(&mut self, times: FsFileTimes) -> std::io::Result<()> {
    let mut inner = self.inner.write();
    if let Some(accessed) = times.accessed {
      inner.accessed = accessed;
    }
    if let Some(modified) = times.modified {
      inner.modified = modified;
    }
    Ok(())
  }
}

impl FsFileSyncAll for InMemoryFile {
  #[inline]
  fn fs_file_sync_all(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl FsFileSyncData for InMemoryFile {
  #[inline]
  fn fs_file_sync_data(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl std::io::Seek for InMemoryFile {
  fn seek(&mut self, pos: std::io::SeekFrom) -> Result<u64> {
    let new_pos: i128 = match pos {
      std::io::SeekFrom::Start(n) => i128::from(n),
      std::io::SeekFrom::End(n) => {
        let len = self.inner.read().data.len();
        (len as i128) + i128::from(n)
      }
      std::io::SeekFrom::Current(n) => (self.pos as i128) + i128::from(n),
    };
    if new_pos < 0 {
      return Err(Error::new(
        ErrorKind::InvalidInput,
        "Seeking before start of file",
      ));
    }
    self.pos = isize::try_from(new_pos).map(|p| p as usize).map_err(|_| {
      Error::new(ErrorKind::InvalidInput, "Seek position exceeds isize::MAX")
    })?;
    Ok(self.pos as u64)
  }
}

impl std::io::Write for InMemoryFile {
  fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
    if buf.is_empty() {
      return Ok(0);
    }
    let time = self.sys.sys_time_now();
    let mut inner = self.inner.write();
    let write_pos = if self.append {
      inner.data.len()
    } else {
      self.pos
    };
    let end = write_pos
      .checked_add(buf.len())
      .filter(|&end| end <= isize::MAX as usize)
      .ok_or_else(|| {
        Error::new(ErrorKind::InvalidInput, "Write position overflow")
      })?;
    if end > inner.data.len() {
      let additional = end - inner.data.len();
      inner.data.try_reserve(additional).map_err(|_| {
        Error::new(ErrorKind::OutOfMemory, "Failed to allocate file buffer")
      })?;
      inner.data.resize(end, 0);
    }
    inner.data[write_pos..end].copy_from_slice(buf);
    inner.modified = time;
    self.pos = end;
    Ok(buf.len())
  }

  fn flush(&mut self) -> std::io::Result<()> {
    Ok(())
  }
}

impl std::io::Read for InMemoryFile {
  fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
    let inner = self.inner.read();
    if self.pos > inner.data.len() {
      return Ok(0);
    }
    let data = &inner.data[self.pos..];
    let len = std::cmp::min(data.len(), buf.len());
    buf[..len].copy_from_slice(&data[..len]);
    self.pos += len;
    Ok(len)
  }
}

// System

impl SystemTimeNow for InMemorySys {
  fn sys_time_now(&self) -> SystemTime {
    self.0.read().time_now()
  }
}

impl SystemRandom for InMemorySys {
  fn sys_random(&self, buf: &mut [u8]) -> std::io::Result<()> {
    fn random_with_seed(state: &mut u64, buf: &mut [u8]) {
      // not the best, but good enough for now
      for byte in buf.iter_mut() {
        // simple linear congruential generator
        *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = (*state >> 24) as u8; // use the top 8 bits
      }
    }

    let mut inner = self.0.write();
    if let Some(seed) = &mut inner.random_seed {
      random_with_seed(seed, buf);
      Ok(())
    } else {
      #[cfg(all(feature = "getrandom", not(target_arch = "wasm32")))]
      {
        drop(inner);
        getrandom::getrandom(buf)
          .map_err(|err| Error::new(ErrorKind::Other, err.to_string()))
      }
      #[cfg(any(not(feature = "getrandom"), target_arch = "wasm32"))]
      {
        random_with_seed(&mut inner.fallback_random_state, buf);
        Ok(())
      }
    }
  }
}

impl ProcessExit for InMemorySys {
  fn process_exit(&self, code: i32) -> ! {
    panic!("process exited with code {code}");
  }
}

impl ThreadSleep for InMemorySys {
  fn thread_sleep(&self, dur: std::time::Duration) {
    if self.0.read().thread_sleep_enabled {
      std::thread::sleep(dur);
    }
  }
}

/// Normalize all intermediate components of the path (ie. remove "./" and "../" components).
/// Similar to `fs::canonicalize()` but doesn't resolve symlinks.
///
/// Taken from Cargo
/// <https://github.com/rust-lang/cargo/blob/af307a38c20a753ec60f0ad18be5abed3db3c9ac/src/cargo/util/paths.rs#L60-L85>
#[inline]
fn normalize_path(path: &Path) -> PathBuf {
  let mut components = path.components().peekable();
  let mut ret =
    if let Some(c @ Component::Prefix(..)) = components.peek().cloned() {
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

// most of these tests were lazily created with ChatGPT
#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Seek;
  use std::io::Write;
  use std::path::Path;
  use std::time::Duration;
  use std::time::SystemTime;

  #[test]
  fn test_env_vars() {
    let sys = InMemorySys::default();
    sys.env_set_var("VALUE", "other");
    assert_eq!(sys.env_var_os("VALUE"), Some("other".into()));
  }

  #[test]
  fn test_create_dir_all() {
    let sys = InMemorySys::default();
    let dir_path = Path::new("/rootDir/subDir");
    assert!(!sys.fs_exists(dir_path).unwrap());
    sys.fs_create_dir_all(dir_path).unwrap();
    assert!(sys.fs_exists(dir_path).unwrap());
    assert!(sys.fs_is_dir(dir_path).unwrap());
  }

  #[test]
  fn test_write_read_file() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/rootDir").unwrap();

    let file_path = "/rootDir/test.txt";
    sys.fs_write(file_path, b"Hello World!").unwrap();
    assert!(sys.fs_exists(file_path).unwrap());
    assert!(sys.fs_is_file(file_path).unwrap());

    let contents = sys.fs_read_to_string(file_path).unwrap();
    assert_eq!(&*contents, "Hello World!");
  }

  #[test]
  fn test_truncate_existing_file() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/rootDir").unwrap();

    let file_path = "/rootDir/data.bin";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let opts = OpenOptions {
      write: true,
      truncate: true,
      ..Default::default()
    };
    let file = sys.fs_open(file_path, &opts).unwrap();
    // file is truncated at open, so should be empty
    let guard = file.inner.read();
    assert!(guard.data.is_empty());
  }

  #[test]
  fn test_rename_file() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/rootDir").unwrap();

    let old_path = "/rootDir/old.txt";
    let new_path = "/rootDir/new.txt";
    sys.fs_write(old_path, b"some data").unwrap();

    sys.fs_rename(old_path, new_path).unwrap();
    assert!(!sys.fs_exists(old_path).unwrap());
    assert!(sys.fs_exists(new_path).unwrap());

    let data = sys.fs_read_to_string(new_path).unwrap();
    assert_eq!(&*data, "some data");
  }

  #[test]
  fn test_remove_file() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/rootDir").unwrap();

    let file_path = "/rootDir/remove_me.txt";
    sys.fs_write(file_path, b"Bye!").unwrap();
    assert!(sys.fs_exists(file_path).unwrap());

    sys.fs_remove_file(file_path).unwrap();
    assert!(!sys.fs_exists(file_path).unwrap());
  }

  #[test]
  fn test_modified_time() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/rootDir").unwrap();

    let file_path = "/rootDir/hello.txt";
    sys.fs_write(file_path, b"Hi!").unwrap();

    // First check if we can get a valid modified time
    let modified = sys.fs_metadata(file_path).unwrap().modified;

    // Since we can't easily freeze or manipulate real time,
    // we'll just assert it's no earlier than the current system time minus some buffer.
    let now = SystemTime::now();
    let duration = now.duration_since(modified);
    assert!(duration.is_ok());

    let opened_file = sys.fs_open(file_path, &OpenOptions::new_read()).unwrap();
    assert_eq!(
      opened_file.fs_file_metadata().unwrap().modified().unwrap(),
      modified
    );
  }

  #[test]
  fn test_exists_no_err() {
    let sys = InMemorySys::default();
    assert!(!sys.fs_exists_no_err("/does/not/exist"));
    sys.fs_create_dir_all("/exists").unwrap();
    assert!(sys.fs_exists_no_err("/exists"));
  }

  #[test]
  fn test_is_file_no_err() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/dir/file.txt", b"contents").unwrap();
    assert!(!sys.fs_is_file_no_err("/no/file"));
    assert!(!sys.fs_is_file_no_err("/dir"));
    assert!(sys.fs_is_file_no_err("/dir/file.txt"));
  }

  #[test]
  fn test_is_dir_no_err() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/dir/file.txt", b"contents").unwrap();
    assert!(!sys.fs_is_dir_no_err("/no/dir"));
    assert!(sys.fs_is_dir_no_err("/dir"));
    assert!(!sys.fs_is_dir_no_err("/dir/file.txt"));
  }

  #[test]
  fn test_file_permissions() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();

    let file_path = "/dir/perm_test.txt";
    sys.fs_write(file_path, b"Testing perms").unwrap();
    let mut file = sys.fs_open(file_path, &OpenOptions::new_read()).unwrap();
    file.fs_file_set_permissions(0o755).unwrap();

    let guard = file.inner.read();
    assert_eq!(guard.mode, 0o755);
  }

  #[test]
  fn test_file_append() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();

    let file_path = "/dir/append_test.txt";
    let mut opts = OpenOptions {
      write: true,
      create: true,
      ..Default::default()
    };
    // Not truncate
    sys.fs_open(file_path, &opts).unwrap(); // creates empty file
                                            // Now open again with append
    opts.append = true;
    let mut file = sys.fs_open(file_path, &opts).unwrap();
    // Should start at position 0 in the code, but let's test manually
    _ = file.write(b"Appending ").unwrap();
    _ = file.write(b"more data").unwrap();

    let contents = sys.fs_read_to_string(file_path).unwrap();
    assert_eq!(&*contents, "Appending more data");
  }

  #[test]
  fn test_create_dir_that_already_exists() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/already/exists").unwrap();
    let result = sys.fs_create_dir_all("/already/exists");
    assert!(
      result.is_ok(),
      "Creating a directory that already exists should succeed"
    );
  }

  #[test]
  fn test_remove_non_empty_directory_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/dir/file.txt", b"data").unwrap();
    let result = sys.fs_remove_file("/dir");
    assert!(
            result.is_err(),
            "Removing a non-empty directory (treated as a directory, not a file) should fail"
        );
  }

  #[test]
  fn test_fs_canonicalize_relative_path() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test/relative").unwrap();
    {
      let mut inner = sys.0.write();
      inner.cwd = PathBuf::from("/test");
    }
    let abs = sys.fs_canonicalize("relative").unwrap();
    assert_eq!(abs, PathBuf::from("/test/relative"));
  }

  #[test]
  fn test_fs_canonicalize_absolute_path() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/absolute").unwrap();
    let abs = sys.fs_canonicalize("/absolute").unwrap();
    assert_eq!(abs, PathBuf::from("/absolute"));
  }

  #[test]
  fn test_fs_canonicalize_empty() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/a/b/c").unwrap();
    sys.env_set_current_dir("/a/b").unwrap();
    let result = sys.fs_canonicalize("");
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
  }

  #[test]
  fn test_sys_random_no_seed() {
    let sys = InMemorySys::default();
    let mut buf1 = [0u8; 8];
    let mut buf2 = [0u8; 8];
    sys.sys_random(&mut buf1).unwrap();
    sys.sys_random(&mut buf2).unwrap();
    // There's no guarantee on exact values without a seed, but it should succeed
    assert_ne!(buf1, [0u8; 8]);
    assert_ne!(buf2, [0u8; 8]);
    assert_ne!(buf1, buf2);
  }

  #[test]
  fn test_thread_sleep_no_op() {
    let sys = InMemorySys::default();
    sys.disable_thread_sleep();
    let start = SystemTime::now();
    sys.thread_sleep(Duration::from_secs(1));
    // Should be effectively no-op, so the elapsed time should be tiny
    let elapsed = start.elapsed().unwrap();
    assert!(
      elapsed < Duration::from_millis(100),
      "Sleep should be disabled"
    );
  }

  #[test]
  fn test_rename_file_to_existing_file() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/dir/file1.txt", b"111").unwrap();
    sys.fs_write("/dir/file2.txt", b"222").unwrap();
    let result = sys.fs_rename("/dir/file1.txt", "/dir/file2.txt");
    assert!(result.is_ok() || result.is_err());
    let file1_exists = sys.fs_exists_no_err("/dir/file1.txt");
    let file2_exists = sys.fs_exists_no_err("/dir/file2.txt");
    assert!(!file1_exists && file2_exists);
  }

  #[test]
  fn test_rename_directory() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/a/old").unwrap();
    sys.fs_write("/a/old/inner.txt", b"hi").unwrap();
    sys.fs_create_dir_all("/a/old/nested").unwrap();
    sys.fs_write("/a/old/nested/deep.txt", b"deep").unwrap();

    sys.fs_rename("/a/old", "/a/new").unwrap();

    assert!(!sys.fs_exists_no_err("/a/old"));
    assert!(sys.fs_is_dir_no_err("/a/new"));
    assert_eq!(&*sys.fs_read_to_string("/a/new/inner.txt").unwrap(), "hi");
    assert_eq!(
      &*sys.fs_read_to_string("/a/new/nested/deep.txt").unwrap(),
      "deep"
    );
  }

  #[test]
  fn test_rename_directory_across_parents() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/src/inner").unwrap();
    sys.fs_write("/src/inner/x.txt", b"x").unwrap();
    sys.fs_create_dir_all("/dst").unwrap();

    sys.fs_rename("/src/inner", "/dst/inner").unwrap();

    assert!(!sys.fs_exists_no_err("/src/inner"));
    assert!(sys.fs_is_dir_no_err("/dst/inner"));
    assert_eq!(&*sys.fs_read_to_string("/dst/inner/x.txt").unwrap(), "x");
  }

  #[test]
  fn test_rename_directory_onto_empty_directory() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/from").unwrap();
    sys.fs_write("/from/keep.txt", b"keep").unwrap();
    sys.fs_create_dir_all("/to").unwrap();

    sys.fs_rename("/from", "/to").unwrap();

    assert!(!sys.fs_exists_no_err("/from"));
    assert_eq!(&*sys.fs_read_to_string("/to/keep.txt").unwrap(), "keep");
  }

  #[test]
  fn test_rename_directory_onto_non_empty_directory_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/from").unwrap();
    sys.fs_create_dir_all("/to").unwrap();
    sys.fs_write("/to/keeper.txt", b"keep").unwrap();

    let err = sys.fs_rename("/from", "/to").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::AlreadyExists);
    assert!(sys.fs_is_dir_no_err("/from"));
    assert!(sys.fs_exists_no_err("/to/keeper.txt"));
  }

  #[test]
  fn test_rename_directory_into_itself_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/a").unwrap();
    let err = sys.fs_rename("/a", "/a/b").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Other);
    assert!(sys.fs_is_dir_no_err("/a"));
  }

  #[test]
  fn test_rename_directory_onto_file_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/file", b"data").unwrap();
    let err = sys.fs_rename("/dir", "/file").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Other);
    assert!(sys.fs_is_dir_no_err("/dir"));
    assert!(sys.fs_is_file_no_err("/file"));
  }

  #[test]
  fn test_rename_file_onto_directory_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/file", b"data").unwrap();
    let err = sys.fs_rename("/file", "/dir").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Other);
    assert!(sys.fs_is_file_no_err("/file"));
    assert!(sys.fs_is_dir_no_err("/dir"));
  }

  #[test]
  fn test_fs_write_into_non_existent_subdir_fails() {
    let sys = InMemorySys::default();
    let result = sys.fs_write("/no-such-subdir/myfile.txt", b"content");
    assert!(
      result.is_err(),
      "Should fail because /no-such-subdir does not exist"
    );
  }

  #[test]
  fn test_fs_read_dir_with_files() {
    let sys = InMemorySys::default();
    let root_dir = "/test";

    // Setup directories and files
    sys.fs_create_dir_all(root_dir).unwrap();
    sys
      .fs_write(format!("{}/file1.txt", root_dir), b"Content 1")
      .unwrap();
    sys
      .fs_write(format!("{}/file2.txt", root_dir), b"Content 2")
      .unwrap();

    // Read directory
    let entries: Vec<_> = sys
      .fs_read_dir(root_dir)
      .unwrap()
      .map(|res| res.unwrap().file_name().to_string_lossy().to_string())
      .collect();

    assert_eq!(entries.len(), 2);
    assert!(entries.contains(&"file1.txt".to_string()));
    assert!(entries.contains(&"file2.txt".to_string()));
  }

  #[test]
  fn test_fs_read_dir_with_subdirectories() {
    let sys = InMemorySys::default();
    let root_dir = "/test";

    // Setup directories and files
    sys
      .fs_create_dir_all(format!("{}/subdir", root_dir))
      .unwrap();
    sys
      .fs_write(format!("{}/subdir/file.txt", root_dir), b"Content")
      .unwrap();

    // Read root directory
    let entries: Vec<_> = sys
      .fs_read_dir(root_dir)
      .unwrap()
      .map(|res| res.unwrap().file_name().to_string_lossy().to_string())
      .collect();

    assert_eq!(entries.len(), 1);
    assert!(entries.contains(&"subdir".to_string()));
  }

  #[test]
  fn test_fs_read_dir_not_a_directory() {
    let sys = InMemorySys::default();
    let file_path = "/file.txt";

    // Create a file
    sys.fs_create_dir_all("/").unwrap();
    sys.fs_write(file_path, b"Content").unwrap();

    // Attempt to read as directory
    let result = sys.fs_read_dir(file_path);
    assert!(result.is_err());
    match result {
      Err(err) => {
        assert_eq!(err.kind(), std::io::ErrorKind::Other);
      }
      _ => panic!("Expected an error"),
    }
  }

  #[test]
  fn test_fs_read_dir_empty_directory() {
    let sys = InMemorySys::default();
    let empty_dir = "/empty";
    sys.fs_create_dir_all(empty_dir).unwrap();

    let entries: Vec<_> = sys
      .fs_read_dir(empty_dir)
      .unwrap()
      .map(|res| res.unwrap().file_name().to_string_lossy().to_string())
      .collect();

    assert!(entries.is_empty());
  }

  #[test]
  fn test_fs_exists() {
    let sys = InMemorySys::default();
    sys.fs_insert("hello.txt", "hello\n");
    assert!(sys.fs_exists("hello.txt").unwrap());
  }

  #[test]
  fn test_hard_link_sync() {
    let sys = InMemorySys::default();
    let empty_dir = "/empty";
    sys.fs_create_dir_all(empty_dir).unwrap();

    sys.fs_write("/empty/file.txt", b"Content").unwrap();
    sys
      .fs_hard_link("/empty/file.txt", "/empty/file2.txt")
      .unwrap();
    assert_eq!(
      sys.fs_read("/empty/file2.txt").unwrap().as_ref(),
      b"Content"
    );
  }

  #[test]
  fn test_seek_start() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();
    let file_path = "/test/seek.txt";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let mut file = sys.fs_open(file_path, &OpenOptions::new_write()).unwrap();

    // Seek to the start of the file
    let new_pos = file.seek(std::io::SeekFrom::Start(0)).unwrap();
    assert_eq!(new_pos, 0);
    assert_eq!(file.pos, 0);
  }

  #[test]
  fn test_seek_end() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();
    let file_path = "/test/seek.txt";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let mut file = sys.fs_open(file_path, &OpenOptions::new_read()).unwrap();

    // Seek to the end of the file
    let new_pos = file.seek(std::io::SeekFrom::End(0)).unwrap();
    assert_eq!(new_pos, 6);
    assert_eq!(file.pos, 6);

    // Seek 2 bytes before the end
    let new_pos = file.seek(std::io::SeekFrom::End(-2)).unwrap();
    assert_eq!(new_pos, 4);
    assert_eq!(file.pos, 4);
  }

  #[test]
  fn test_seek_current() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();
    let file_path = "/test/seek.txt";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let mut file = sys.fs_open(file_path, &OpenOptions::new_write()).unwrap();

    // Seek 2 bytes forward from the start
    let new_pos = file.seek(std::io::SeekFrom::Current(2)).unwrap();
    assert_eq!(new_pos, 2);
    assert_eq!(file.pos, 2);

    // Seek 1 byte backward from the current position
    let new_pos = file.seek(std::io::SeekFrom::Current(-1)).unwrap();
    assert_eq!(new_pos, 1);
    assert_eq!(file.pos, 1);
  }

  #[test]
  fn test_seek_before_start_fails() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();
    let file_path = "/test/seek.txt";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let mut file = sys.fs_open(file_path, &OpenOptions::new_write()).unwrap();

    // Attempt to seek before the start of the file
    let result = file.seek(std::io::SeekFrom::End(-1000));
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
  }

  #[test]
  fn test_seek_write_position() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();
    let file_path = "/test/seek_write.txt";
    sys.fs_write(file_path, b"abcdef").unwrap();

    let mut file = sys
      .fs_open(
        file_path,
        &OpenOptions {
          truncate: false,
          write: false,
          ..Default::default()
        },
      )
      .unwrap();

    // Seek to position 3 and write data
    file.seek(std::io::SeekFrom::Start(3)).unwrap();
    file.write_all(b"XYZ").unwrap();
    // Seek then write past the end
    file.seek(std::io::SeekFrom::End(2)).unwrap();
    file.write_all(b"a").unwrap();

    let contents = sys.fs_read_to_string(file_path).unwrap();
    assert_eq!(&*contents, "abcXYZ\0\0a");
  }

  #[test]
  fn test_temp_dir() {
    let sys = InMemorySys::default();
    assert!(sys.env_temp_dir().is_err());
    sys.fs_create_dir_all("/test").unwrap();
    assert_eq!(sys.env_temp_dir().unwrap(), PathBuf::from("/tmp"));

    #[cfg(windows)]
    {
      let sys = InMemorySys::default();
      sys.fs_create_dir_all(r"C:\test").unwrap();
      assert_eq!(sys.env_temp_dir().unwrap(), PathBuf::from(r"C:\tmp"));
    }
  }

  #[test]
  fn test_remove_dir() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test/test").unwrap();
    assert!(sys.fs_remove_dir("/test").is_err());
    assert!(sys.fs_remove_dir("/test/test").is_ok());
    sys.fs_create_dir_all("/test/test").unwrap();
    assert!(sys.fs_remove_dir_all("/test").is_ok());
    assert!(!sys.fs_exists_no_err("/test"));
  }

  #[test]
  fn test_new_with_cwd() {
    let cwd = if cfg!(windows) { "C:\\dir" } else { "/dir" };

    let sys = InMemorySys::new_with_cwd(cwd);
    assert_eq!(sys.env_current_dir().unwrap(), PathBuf::from(cwd));
    assert!(sys.fs_is_dir(cwd).unwrap());
  }

  #[test]
  fn test_set_permissions_all_types() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/test").unwrap();

    // Test file permissions
    sys.fs_write("/test/file.txt", b"content").unwrap();
    sys.fs_set_permissions("/test/file.txt", 0o600).unwrap();
    let metadata = sys.fs_metadata("/test/file.txt").unwrap();
    assert_eq!(metadata.mode().unwrap(), 0o600);

    // Test directory permissions
    sys.fs_set_permissions("/test", 0o700).unwrap();
    let dir_metadata = sys.fs_metadata("/test").unwrap();
    assert_eq!(dir_metadata.mode().unwrap(), 0o700);

    // Test symlink permissions
    sys
      .fs_symlink_file("/test/file.txt", "/test/link.txt")
      .unwrap();
    sys.fs_set_permissions("/test/link.txt", 0o755).unwrap();
    // This follows the symlink, so it changes the target file's mode
    let file_metadata = sys.fs_metadata("/test/file.txt").unwrap();
    assert_eq!(file_metadata.mode().unwrap(), 0o755);
  }

  #[test]
  fn test_relative_symlink_target() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/a/b").unwrap();
    sys.fs_create_dir_all("/a/real").unwrap();
    sys.fs_write("/a/b/target.txt", "target").unwrap();
    sys.fs_write("/a/real/file.txt", "file").unwrap();

    // relative to the symlink's directory and not the cwd
    sys.fs_symlink_file("target.txt", "/a/b/link.txt").unwrap();
    assert_eq!(
      sys.fs_read_link("/a/b/link.txt").unwrap(),
      PathBuf::from("target.txt")
    );
    assert_eq!(
      sys.fs_canonicalize("/a/b/link.txt").unwrap(),
      PathBuf::from("/a/b/target.txt")
    );
    assert!(sys.fs_is_file("/a/b/link.txt").unwrap());
    assert_eq!(sys.fs_read_to_string("/a/b/link.txt").unwrap(), "target");

    sys.fs_symlink_dir("../real", "/a/b/dir_link").unwrap();
    assert_eq!(
      sys.fs_canonicalize("/a/b/dir_link").unwrap(),
      PathBuf::from("/a/real")
    );
    assert_eq!(
      sys.fs_read_to_string("/a/b/dir_link/file.txt").unwrap(),
      "file"
    );

    // relative path to a symlink
    sys.env_set_current_dir("/a/b").unwrap();
    assert_eq!(
      sys.fs_read_link("link.txt").unwrap(),
      PathBuf::from("target.txt")
    );
    assert_eq!(sys.fs_read_to_string("link.txt").unwrap(), "target");
  }

  #[test]
  fn test_symlink_in_middle_of_path() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/real/sub").unwrap();
    sys.fs_write("/real/sub/file.txt", "file").unwrap();
    sys.fs_symlink_dir("/real", "/dir_link").unwrap();
    sys
      .fs_symlink_file("/dir_link/sub/file.txt", "/file_link.txt")
      .unwrap();

    assert_eq!(
      sys.fs_canonicalize("/dir_link/sub/file.txt").unwrap(),
      PathBuf::from("/real/sub/file.txt")
    );
    assert!(sys.fs_is_file("/dir_link/sub/file.txt").unwrap());
    assert!(sys.fs_is_dir("/dir_link/sub").unwrap());
    assert!(!sys.fs_exists("/dir_link/sub/missing.txt").unwrap());
    assert_eq!(
      sys.fs_canonicalize("/file_link.txt").unwrap(),
      PathBuf::from("/real/sub/file.txt")
    );
    assert_eq!(sys.fs_read_to_string("/file_link.txt").unwrap(), "file");

    // the final component is still not followed
    assert!(sys
      .fs_symlink_metadata("/file_link.txt")
      .unwrap()
      .file_type()
      .is_symlink());
    assert!(sys
      .fs_symlink_metadata("/dir_link/sub/file.txt")
      .unwrap()
      .file_type()
      .is_file());

    // writing through a symlink writes to the target
    sys.fs_write("/file_link.txt", "updated").unwrap();
    assert_eq!(
      sys.fs_read_to_string("/real/sub/file.txt").unwrap(),
      "updated"
    );
    assert!(sys.fs_is_symlink("/file_link.txt").unwrap());
  }

  #[test]
  fn test_symlink_loop_in_middle_of_path() {
    let sys = InMemorySys::default();
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_symlink_dir("/dir/b", "/dir/a").unwrap();
    sys.fs_symlink_dir("/dir/a", "/dir/b").unwrap();
    let err = sys.fs_metadata("/dir/a/file.txt").unwrap_err();
    assert!(err.to_string().contains("Symlink loop detected"), "{err}");
  }

  #[test]
  fn test_write_overwrites_in_place_without_truncating() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_write("/file.txt", b"hello world").unwrap();

    let mut file = sys
      .fs_open(
        "/file.txt",
        &OpenOptions {
          write: true,
          ..Default::default()
        },
      )
      .unwrap();
    file.write_all(b"H").unwrap();
    file.seek(std::io::SeekFrom::Start(6)).unwrap();
    file.write_all(b"W").unwrap();
    // empty write past EOF does not extend the file
    file.seek(std::io::SeekFrom::End(5)).unwrap();
    assert_eq!(file.write(b"").unwrap(), 0);

    assert_eq!(&*sys.fs_read_to_string("/file.txt").unwrap(), "Hello World");
  }

  #[test]
  fn test_append_writes_at_eof_after_seek_and_concurrent_writes() {
    use std::io::Read;

    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_write("/log.txt", b"a").unwrap();

    let mut read_append_opts = OpenOptions::new_append();
    read_append_opts.read = true;
    let mut handle1 = sys.fs_open("/log.txt", &read_append_opts).unwrap();
    let mut handle2 =
      sys.fs_open("/log.txt", &OpenOptions::new_append()).unwrap();

    // read+append handle starts at position 0 so reads see existing data
    let mut initial = String::new();
    handle1.read_to_string(&mut initial).unwrap();
    assert_eq!(initial, "a");

    handle2.write_all(b"b").unwrap();
    handle1.seek(std::io::SeekFrom::Start(0)).unwrap();
    assert_eq!(handle1.write(b"").unwrap(), 0);
    assert_eq!(handle1.pos, 0);
    handle1.write_all(b"c").unwrap();

    assert_eq!(&*sys.fs_read_to_string("/log.txt").unwrap(), "abc");
  }

  #[test]
  fn test_seek_underflow_and_extreme_offsets() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_write("/file.txt", b"abc").unwrap();
    let mut file = sys.fs_open("/file.txt", &OpenOptions::new_read()).unwrap();

    assert_eq!(
      file
        .seek(std::io::SeekFrom::Current(-1))
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidInput
    );
    assert_eq!(
      file
        .seek(std::io::SeekFrom::End(i64::MIN))
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidInput
    );
    assert_eq!(
      file
        .seek(std::io::SeekFrom::Start(u64::MAX))
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidInput
    );
    assert_eq!(
      file
        .seek(std::io::SeekFrom::End(i64::MAX))
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidInput
    );
    assert_eq!(file.pos, 0);

    // seeking to isize::MAX then writing fails without panicking or moving pos
    let max_pos = isize::MAX as u64;
    assert_eq!(
      file.seek(std::io::SeekFrom::Start(max_pos)).unwrap(),
      max_pos
    );
    assert_eq!(
      file.write(b"a").unwrap_err().kind(),
      ErrorKind::InvalidInput
    );
    assert_eq!(file.pos, isize::MAX as usize);

    // set_len beyond isize::MAX fails without panicking
    assert_eq!(
      file.fs_file_set_len(u64::MAX).unwrap_err().kind(),
      ErrorKind::InvalidInput
    );
  }

  #[test]
  fn test_fs_file_metadata_survives_rename_and_unlink() {
    let sys = InMemorySys::new_with_cwd("/");
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(200);
    sys.set_time(Some(t0));
    sys.fs_write("/orig.txt", b"hello").unwrap();

    let mut file = sys.fs_open("/orig.txt", &OpenOptions::new_read()).unwrap();
    sys.fs_rename("/orig.txt", "/moved.txt").unwrap();
    sys.fs_remove_file("/moved.txt").unwrap();

    let meta = file.fs_file_metadata().unwrap();
    assert_eq!(meta.file_type(), FileType::File);
    assert_eq!(meta.len(), 5);
    assert_eq!(meta.modified().unwrap(), t0);

    sys.set_time(Some(t1));
    file.fs_file_set_len(2).unwrap();
    let meta = file.fs_file_metadata().unwrap();
    assert_eq!(meta.len(), 2);
    assert_eq!(meta.modified().unwrap(), t1);
  }

  #[test]
  fn test_open_create_new_semantics() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_create_dir_all("/dir").unwrap();

    // create_new succeeds even when create is false
    let mut opts = OpenOptions::new();
    opts.write = true;
    opts.create_new = true;
    let mut file = sys.fs_open("/new.txt", &opts).unwrap();
    file.write_all(b"created").unwrap();
    drop(file);
    assert_eq!(&*sys.fs_read_to_string("/new.txt").unwrap(), "created");

    // fails with AlreadyExists on existing file without truncating
    opts.truncate = true;
    assert_eq!(
      sys.fs_open("/new.txt", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    assert_eq!(&*sys.fs_read_to_string("/new.txt").unwrap(), "created");

    // fails with AlreadyExists on existing directory
    assert_eq!(
      sys.fs_open("/dir", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );

    // fails with AlreadyExists on dangling symlink without creating target
    sys
      .fs_symlink_file("/missing_target.txt", "/dangling")
      .unwrap();
    assert_eq!(
      sys.fs_open("/dangling", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    assert!(!sys.fs_exists("/missing_target.txt").unwrap());
  }

  #[test]
  fn test_empty_paths_return_not_found_and_preserve_cwd() {
    let sys = InMemorySys::new_with_cwd("/work");
    sys.fs_write("/work/keep.txt", "keep").unwrap();

    assert!(!sys.fs_exists("").unwrap());
    assert_eq!(sys.fs_metadata("").unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(
      sys.fs_symlink_metadata("").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(sys.fs_read("").unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(
      sys.fs_read_dir("").err().unwrap().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_remove_dir("").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_remove_dir_all("").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_remove_file("").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys
        .fs_create_dir("", &CreateDirOptions::default())
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_create_dir_all("").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_hard_link("", "/work/link.txt").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_hard_link("/work/keep.txt", "").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys
        .fs_symlink_file("/work/keep.txt", "")
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_rename("", "/work/other").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.fs_rename("/work/keep.txt", "").unwrap_err().kind(),
      ErrorKind::NotFound
    );
    assert_eq!(
      sys.env_set_current_dir("").unwrap_err().kind(),
      ErrorKind::NotFound
    );

    assert!(sys.fs_is_dir("/work").unwrap());
    assert_eq!(&*sys.fs_read_to_string("/work/keep.txt").unwrap(), "keep");
  }

  #[test]
  fn test_env_set_current_dir_rejects_file() {
    let sys = InMemorySys::new_with_cwd("/work");
    sys.fs_write("/work/file.txt", "data").unwrap();
    let err = sys.env_set_current_dir("file.txt").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotADirectory);
    assert_eq!(sys.env_current_dir().unwrap(), PathBuf::from("/work"));
  }

  #[test]
  fn test_env_programs_dir() {
    let sys = InMemorySys::default();
    if cfg!(windows) {
      assert_eq!(sys.env_programs_dir(), None);
      sys.env_set_var("LOCALAPPDATA", r"C:\Users\test\AppData\Local");
      assert_eq!(
        sys.env_programs_dir(),
        Some(PathBuf::from(r"C:\Users\test\AppData\Local\Programs"))
      );
    } else {
      sys.env_set_var("LOCALAPPDATA", "/should/be/ignored");
      assert_eq!(sys.env_programs_dir(), None);
    }
  }

  #[test]
  fn test_create_dir_options_recursive_and_mode() {
    // fresh default InMemorySys lazily materializes root for direct children
    // without creating missing intermediate parents
    let fresh = InMemorySys::default();
    assert_eq!(
      fresh
        .fs_create_dir("/missing/child", &CreateDirOptions::default())
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );
    fresh
      .fs_create_dir("/top", &CreateDirOptions::default())
      .unwrap();
    assert!(fresh.fs_is_dir("/top").unwrap());

    let fresh_root = InMemorySys::default();
    fresh_root
      .fs_create_dir("/", &CreateDirOptions::default())
      .unwrap();
    assert_eq!(
      fresh_root
        .fs_create_dir("/", &CreateDirOptions::default())
        .unwrap_err()
        .kind(),
      ErrorKind::AlreadyExists
    );

    let sys = InMemorySys::new_with_cwd("/");

    // non-recursive fails when parent is missing
    assert_eq!(
      sys
        .fs_create_dir("/missing/child", &CreateDirOptions::default())
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );

    // non-recursive creates single directory with requested mode
    let mut opts = CreateDirOptions::new();
    opts.mode(0o700);
    sys.fs_create_dir("/dir", &opts).unwrap();
    assert_eq!(sys.fs_metadata("/dir").unwrap().mode().unwrap(), 0o700);

    // non-recursive fails when target already exists
    assert_eq!(
      sys.fs_create_dir("/dir", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );

    // recursive creates parents with requested mode and succeeds if existing dir
    opts.recursive();
    sys.fs_create_dir("/a/b", &opts).unwrap();
    assert_eq!(sys.fs_metadata("/a").unwrap().mode().unwrap(), 0o700);
    assert_eq!(sys.fs_metadata("/a/b").unwrap().mode().unwrap(), 0o700);
    sys.fs_create_dir("/a/b", &opts).unwrap();

    // fails with AlreadyExists when target is a file or dangling symlink
    sys.fs_write("/file.txt", "data").unwrap();
    assert_eq!(
      sys.fs_create_dir("/file.txt", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    sys.fs_symlink_file("/missing", "/dangling").unwrap();
    assert_eq!(
      sys.fs_create_dir("/dangling", &opts).unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    // recursive does not materialize a mid-path dangling symlink's target
    assert_eq!(
      sys
        .fs_create_dir("/dangling/sub", &opts)
        .unwrap_err()
        .kind(),
      ErrorKind::AlreadyExists
    );
    assert!(!sys.fs_exists("/missing").unwrap());

    // recursive succeeds when target is a symlink to an existing directory
    sys.fs_symlink_dir("/dir", "/dir_link").unwrap();
    sys.fs_create_dir("/dir_link", &opts).unwrap();
    // recursive creates subdirectories through a valid directory symlink
    sys.fs_create_dir("/dir_link/nested/leaf", &opts).unwrap();
    assert!(sys.fs_is_dir("/dir/nested/leaf").unwrap());
    // non-recursive fails on symlink to existing directory
    assert_eq!(
      sys
        .fs_create_dir("/dir_link", &CreateDirOptions::default())
        .unwrap_err()
        .kind(),
      ErrorKind::AlreadyExists
    );
  }

  #[test]
  fn test_remove_file_removes_symlinks() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_write("/target.txt", "data").unwrap();
    sys.fs_symlink_file("/target.txt", "/link.txt").unwrap();
    sys.fs_symlink_file("/missing.txt", "/dangling").unwrap();

    sys.fs_remove_file("/link.txt").unwrap();
    assert!(!sys.fs_exists("/link.txt").unwrap());
    assert!(sys.fs_exists("/target.txt").unwrap());

    sys.fs_remove_file("/dangling").unwrap();
    assert!(!sys.fs_exists("/dangling").unwrap());
  }

  #[test]
  fn test_symlink_file_invalid_root_returns_err() {
    let sys = InMemorySys::new_with_cwd("/");
    assert!(sys.fs_symlink_file("/a", "/").is_err());
  }

  #[test]
  fn test_hard_link_shares_underlying_file_and_rejects_existing_dst() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_write("/a.txt", "initial").unwrap();
    sys.fs_hard_link("/a.txt", "/b.txt").unwrap();

    // mutating via one hard link is visible through the other
    sys.fs_write("/a.txt", "updated").unwrap();
    assert_eq!(&*sys.fs_read_to_string("/b.txt").unwrap(), "updated");

    // removing one link keeps the other intact
    sys.fs_remove_file("/a.txt").unwrap();
    assert_eq!(&*sys.fs_read_to_string("/b.txt").unwrap(), "updated");

    // linking onto an existing entry fails with AlreadyExists
    sys.fs_write("/c.txt", "other").unwrap();
    assert_eq!(
      sys.fs_hard_link("/b.txt", "/c.txt").unwrap_err().kind(),
      ErrorKind::AlreadyExists
    );
    assert_eq!(&*sys.fs_read_to_string("/c.txt").unwrap(), "other");
  }

  #[test]
  fn test_rename_symlinks_and_missing_dest_parent() {
    let sys = InMemorySys::new_with_cwd("/");
    sys.fs_create_dir_all("/dir").unwrap();
    sys.fs_write("/file.txt", "hello").unwrap();

    // renaming nonexistent path onto itself returns NotFound
    assert_eq!(
      sys
        .fs_rename("/nonexistent", "/nonexistent")
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );

    // missing destination parent fails without losing source or creating dirs
    assert_eq!(
      sys
        .fs_rename("/file.txt", "/no_such_dir/file.txt")
        .unwrap_err()
        .kind(),
      ErrorKind::NotFound
    );
    assert!(!sys.fs_exists("/no_such_dir").unwrap());
    assert_eq!(&*sys.fs_read_to_string("/file.txt").unwrap(), "hello");

    // renaming a dangling symlink moves the symlink itself
    sys.fs_symlink_file("/missing", "/dangling").unwrap();
    sys.fs_rename("/dangling", "/dangling2").unwrap();
    assert!(!sys.fs_exists("/dangling").unwrap());
    assert!(sys.fs_is_symlink("/dangling2").unwrap());
    assert_eq!(
      sys.fs_read_link("/dangling2").unwrap(),
      PathBuf::from("/missing")
    );

    // renaming a file onto a directory symlink replaces the symlink
    sys.fs_symlink_dir("/dir", "/dir_link").unwrap();
    sys.fs_rename("/file.txt", "/dir_link").unwrap();
    assert!(sys.fs_is_file("/dir_link").unwrap());
    assert!(!sys.fs_is_symlink("/dir_link").unwrap());
    assert!(sys.fs_is_dir("/dir").unwrap());

    // renaming a directory into itself via a symlink fails without data loss
    sys.fs_write("/dir/inside.txt", "ok").unwrap();
    sys.fs_symlink_dir("/dir", "/link_to_dir").unwrap();
    assert!(sys.fs_rename("/dir", "/link_to_dir/sub").is_err());
    assert_eq!(&*sys.fs_read_to_string("/dir/inside.txt").unwrap(), "ok");
  }

  #[test]
  fn test_set_file_times_relative_paths_and_preserve_created() {
    let sys = InMemorySys::new_with_cwd("/work");
    let t_create = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
    let t_access = SystemTime::UNIX_EPOCH + Duration::from_secs(20);
    let t_mod = SystemTime::UNIX_EPOCH + Duration::from_secs(30);
    let t_change = SystemTime::UNIX_EPOCH + Duration::from_secs(40);

    sys.set_time(Some(t_create));
    sys.fs_write("file.txt", "data").unwrap();
    sys.fs_symlink_file("file.txt", "link.txt").unwrap();

    sys.set_time(Some(t_change));
    sys.fs_set_file_times("file.txt", t_access, t_mod).unwrap();
    let meta = sys.fs_metadata("file.txt").unwrap();
    assert_eq!(meta.created().unwrap(), t_create);
    assert_eq!(meta.accessed().unwrap(), t_access);
    assert_eq!(meta.modified().unwrap(), t_mod);
    assert_eq!(meta.changed().unwrap(), t_change);

    let t_link_access = SystemTime::UNIX_EPOCH + Duration::from_secs(50);
    let t_link_mod = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
    sys
      .fs_set_symlink_file_times("link.txt", t_link_access, t_link_mod)
      .unwrap();
    let link_meta = sys.fs_symlink_metadata("link.txt").unwrap();
    assert_eq!(link_meta.created().unwrap(), t_create);
    assert_eq!(link_meta.accessed().unwrap(), t_link_access);
    assert_eq!(link_meta.modified().unwrap(), t_link_mod);
    assert_eq!(link_meta.changed().unwrap(), t_change);
    // target file was not affected by symlink file times
    assert_eq!(
      sys.fs_metadata("file.txt").unwrap().modified().unwrap(),
      t_mod
    );
  }

  #[test]
  fn test_sys_random_with_seed_is_deterministic_and_advances() {
    let sys1 = InMemorySys::default();
    let sys2 = InMemorySys::default();
    sys1.set_seed(Some(42));
    sys2.set_seed(Some(42));

    let a1 = sys1.sys_random_u64().unwrap();
    let a2 = sys1.sys_random_u64().unwrap();
    let b1 = sys2.sys_random_u64().unwrap();
    let b2 = sys2.sys_random_u64().unwrap();

    assert_eq!(a1, b1);
    assert_eq!(a2, b2);
    assert_ne!(a1, a2);
  }
}
