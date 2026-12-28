use std::borrow::Cow;
use std::env;
use std::fs;
use std::io::Result;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use io::IsTerminal;

use super::RealSys;
use super::strip_unc_prefix;

use crate::*;

// ==== Environment ====

impl EnvCurrentDir for RealSys {
  #[inline]
  fn env_current_dir(&self) -> std::io::Result<PathBuf> {
    env::current_dir()
  }
}

impl BaseEnvSetCurrentDir for RealSys {
  #[inline]
  fn base_env_set_current_dir(&self, path: &Path) -> std::io::Result<()> {
    env::set_current_dir(path)
  }
}

impl BaseEnvVar for RealSys {
  #[inline]
  fn base_env_var_os(&self, key: &OsStr) -> Option<OsString> {
    env::var_os(key)
  }
}

impl EnvVars for RealSys {
  type EnvVarsOs = env::VarsOs;

  #[inline]
  fn env_vars_os(&self) -> Self::EnvVarsOs {
    env::vars_os()
  }
}

impl BaseEnvRemoveVar for RealSys {
  #[inline]
  unsafe fn base_env_remove_var(&self, key: &OsStr) {
    // SAFETY: caller upholds `BaseEnvRemoveVar::base_env_remove_var` contract
    unsafe {
      env::remove_var(key);
    }
  }
}

impl BaseEnvSetVar for RealSys {
  #[inline]
  unsafe fn base_env_set_var(&self, key: &OsStr, value: &OsStr) {
    // SAFETY: caller upholds `BaseEnvSetVar::base_env_set_var` contract
    unsafe {
      env::set_var(key, value);
    }
  }
}

#[cfg(unix)]
impl EnvUmask for RealSys {
  fn env_umask(&self) -> std::io::Result<u32> {
    use libc::mode_t;
    use libc::umask;

    // SAFETY: libc calls
    unsafe {
      // unfortunately there's no way to get the umask without setting it
      // temporarily... so we set the value then restore it after
      let current_umask = umask(0o000 as mode_t);
      umask(current_umask);
      Ok(current_umask as u32)
    }
  }
}

#[cfg(not(unix))]
impl EnvUmask for RealSys {
  fn env_umask(&self) -> std::io::Result<u32> {
    Err(std::io::Error::new(
      ErrorKind::Unsupported,
      "umask is not supported on this platform",
    ))
  }
}

#[cfg(unix)]
impl EnvSetUmask for RealSys {
  fn env_set_umask(&self, value: u32) -> std::io::Result<u32> {
    // SAFETY: libc calls
    unsafe {
      use libc::mode_t;
      use libc::umask;

      let current_umask = umask(value as mode_t);
      Ok(current_umask as u32)
    }
  }
}

#[cfg(not(unix))]
impl EnvSetUmask for RealSys {
  fn env_set_umask(&self, _umask: u32) -> std::io::Result<u32> {
    Err(std::io::Error::new(
      ErrorKind::Unsupported,
      "umask is not supported on this platform",
    ))
  }
}

#[cfg(any(target_os = "windows", unix))]
impl EnvCacheDir for RealSys {
  #[inline]
  fn env_cache_dir(&self) -> Option<PathBuf> {
    real_cache_dir_with_env(self)
  }
}

/// Uses the provided env for environment variables and the home
/// directory, but falls back to real sys calls.
#[cfg(any(target_os = "windows", unix))]
pub fn real_cache_dir_with_env(
  env: &(impl EnvVar + EnvHomeDir + ?Sized),
) -> Option<PathBuf> {
  #[cfg(target_os = "windows")]
  {
    let _ = env;
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)
  }
  #[cfg(unix)]
  {
    if cfg!(target_os = "macos") {
      env.env_home_dir().map(|h| h.join("Library/Caches"))
    } else {
      env
        .env_var_path("XDG_CACHE_HOME")
        .or_else(|| env.env_home_dir().map(|home| home.join(".cache")))
    }
  }
}

#[cfg(any(target_os = "windows", unix))]
impl EnvHomeDir for RealSys {
  fn env_home_dir(&self) -> Option<PathBuf> {
    real_home_dir_with_env(self)
  }
}

#[cfg(target_os = "windows")]
impl EnvProgramsDir for RealSys {
  fn env_programs_dir(&self) -> Option<PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_UserProgramFiles)
  }
}

#[cfg(not(target_os = "windows"))]
impl EnvProgramsDir for RealSys {
  #[inline]
  fn env_programs_dir(&self) -> Option<PathBuf> {
    None
  }
}

/// Uses the provided env for environment variables, but falls
/// back to real sys calls.
#[cfg(any(target_os = "windows", unix))]
pub fn real_home_dir_with_env(env: &(impl EnvVar + ?Sized)) -> Option<PathBuf> {
  #[cfg(target_os = "windows")]
  {
    env.env_var_path("USERPROFILE").or_else(|| {
      known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Profile)
    })
  }
  #[cfg(unix)]
  {
    // This piece of code was taken from the deprecated home_dir() function in Rust's standard library
    fn fallback() -> Option<std::ffi::OsString> {
      const MAX_BUF_SIZE: usize = 1024 * 1024;
      // SAFETY: libc sysconf call
      let sysconf_max = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
      let mut amt = match sysconf_max {
        n if n <= 0 => 1024_usize,
        n => (n as usize).min(MAX_BUF_SIZE),
      };
      loop {
        let mut buf = vec![0 as libc::c_char; amt];
        // SAFETY: zeroed libc::passwd struct and getpwuid_r call with valid buffer
        let (status, result, passwd) = unsafe {
          let mut passwd: libc::passwd = std::mem::zeroed();
          let mut result = std::ptr::null_mut();
          let status = libc::getpwuid_r(
            libc::getuid(),
            &mut passwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
          );
          (status, result, passwd)
        };
        if status == 0 {
          if result.is_null() || passwd.pw_dir.is_null() {
            return None;
          }
          // SAFETY: getpwuid_r succeeded and pw_dir points into `buf` as a NUL-terminated string
          let bytes = unsafe { std::ffi::CStr::from_ptr(passwd.pw_dir) }
            .to_bytes()
            .to_vec();
          if bytes.is_empty() {
            return None;
          }
          return Some(std::os::unix::ffi::OsStringExt::from_vec(bytes));
        }
        if status == libc::EINTR {
          continue;
        }
        if status == libc::ERANGE && amt < MAX_BUF_SIZE {
          amt = amt.saturating_mul(2).min(MAX_BUF_SIZE);
          continue;
        }
        return None;
      }
    }

    env
      .env_var_path("HOME")
      .or_else(|| fallback().map(PathBuf::from))
  }
}

impl EnvTempDir for RealSys {
  #[inline]
  fn env_temp_dir(&self) -> std::io::Result<PathBuf> {
    Ok(env::temp_dir())
  }
}

// ==== File System ====

impl BaseFsCanonicalize for RealSys {
  #[inline]
  fn base_fs_canonicalize(&self, path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map(strip_unc_prefix)
  }
}

#[cfg(unix)]
impl BaseFsChown for RealSys {
  #[inline]
  fn base_fs_chown(
    &self,
    path: &Path,
    uid: Option<u32>,
    gid: Option<u32>,
  ) -> io::Result<()> {
    std::os::unix::fs::chown(path, uid, gid)
  }
}

#[cfg(not(unix))]
impl BaseFsChown for RealSys {
  #[inline]
  fn base_fs_chown(
    &self,
    _path: &Path,
    _uid: Option<u32>,
    _gid: Option<u32>,
  ) -> io::Result<()> {
    Err(Error::new(
      ErrorKind::Unsupported,
      "chown is not supported on this platform",
    ))
  }
}

#[cfg(unix)]
impl BaseFsSymlinkChown for RealSys {
  #[inline]
  fn base_fs_symlink_chown(
    &self,
    path: &Path,
    uid: Option<u32>,
    gid: Option<u32>,
  ) -> io::Result<()> {
    std::os::unix::fs::lchown(path, uid, gid)
  }
}

#[cfg(not(unix))]
impl BaseFsSymlinkChown for RealSys {
  #[inline]
  fn base_fs_symlink_chown(
    &self,
    _path: &Path,
    _uid: Option<u32>,
    _gid: Option<u32>,
  ) -> io::Result<()> {
    Err(Error::new(
      ErrorKind::Unsupported,
      "lchown is not supported on this platform",
    ))
  }
}

#[cfg(target_vendor = "apple")]
impl BaseFsCloneFile for RealSys {
  #[inline]
  fn base_fs_clone_file(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: `from` and `to` are valid C strings.
    let ret = unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) };
    if ret != 0 {
      return Err(std::io::Error::last_os_error());
    }
    Ok(())
  }
}

#[cfg(not(target_vendor = "apple"))]
impl BaseFsCloneFile for RealSys {
  fn base_fs_clone_file(&self, _from: &Path, _to: &Path) -> io::Result<()> {
    Err(std::io::Error::new(
      ErrorKind::Unsupported,
      "clonefile is not supported on this platform",
    ))
  }
}

impl BaseFsCopy for RealSys {
  #[inline]
  fn base_fs_copy(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    fs::copy(from, to).map(|_| ())
  }
}

impl BaseFsCreateDir for RealSys {
  fn base_fs_create_dir(
    &self,
    path: &Path,
    options: &CreateDirOptions,
  ) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(options.recursive);
    #[cfg(unix)]
    {
      use std::os::unix::fs::DirBuilderExt;
      if let Some(mode) = options.mode {
        builder.mode(mode);
      }
    }
    builder.create(path)
  }
}

impl BaseFsHardLink for RealSys {
  #[inline]
  fn base_fs_hard_link(&self, src: &Path, dst: &Path) -> Result<()> {
    fs::hard_link(src, dst)
  }
}

impl BaseFsCreateJunction for RealSys {
  fn base_fs_create_junction(
    &self,
    original: &Path,
    junction: &Path,
  ) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
      junction::create(original, junction)
    }
    #[cfg(not(target_os = "windows"))]
    {
      _ = (original, junction);
      Err(Error::new(
        ErrorKind::Unsupported,
        "Creating NTFS junctions is not supported on this platform",
      ))
    }
  }
}

macro_rules! unix_metadata_prop {
  ($id:ident, $type:ident) => {
    #[inline]
    fn $id(&self) -> Result<$type> {
      #[cfg(unix)]
      {
        use std::os::unix::fs::MetadataExt;
        Ok(self.0.$id())
      }
      #[cfg(not(unix))]
      {
        Err(Error::new(
          ErrorKind::Unsupported,
          concat!(stringify!($id), " is not supported on this platform"),
        ))
      }
    }
  };
}

macro_rules! unix_metadata_file_type_prop {
  ($id:ident, $type:ident) => {
    #[inline]
    fn $id(&self) -> Result<$type> {
      #[cfg(unix)]
      {
        use std::os::unix::fs::FileTypeExt;
        Ok(self.0.file_type().$id())
      }
      #[cfg(not(unix))]
      {
        Err(Error::new(
          ErrorKind::Unsupported,
          concat!(stringify!($id), " is not supported on this platform"),
        ))
      }
    }
  };
}

/// A wrapper type is used in order to force usages to
/// `use sys_traits::FsMetadataValue` so that the code
/// compiles under Wasm.
#[derive(Debug, Clone)]
pub struct RealFsMetadata(fs::Metadata);

impl FsMetadataValue for RealFsMetadata {
  #[inline]
  fn file_type(&self) -> FileType {
    self.0.file_type().into()
  }

  #[inline]
  fn len(&self) -> u64 {
    self.0.len()
  }

  #[inline]
  fn accessed(&self) -> Result<SystemTime> {
    self.0.accessed()
  }

  #[inline]
  fn changed(&self) -> Result<SystemTime> {
    #[cfg(unix)]
    {
      use std::os::unix::fs::MetadataExt;
      unix_timestamp_to_system_time(self.0.ctime(), self.0.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
      Err(Error::new(
        ErrorKind::Unsupported,
        "ctime is not supported on this platform",
      ))
    }
  }

  #[inline]
  fn created(&self) -> Result<SystemTime> {
    self.0.created()
  }

  #[inline]
  fn modified(&self) -> Result<SystemTime> {
    self.0.modified()
  }

  unix_metadata_prop!(dev, u64);
  unix_metadata_prop!(ino, u64);
  unix_metadata_prop!(mode, u32);
  unix_metadata_prop!(nlink, u64);
  unix_metadata_prop!(uid, u32);
  unix_metadata_prop!(gid, u32);
  unix_metadata_prop!(rdev, u64);
  unix_metadata_prop!(blksize, u64);
  unix_metadata_prop!(blocks, u64);
  unix_metadata_file_type_prop!(is_block_device, bool);
  unix_metadata_file_type_prop!(is_char_device, bool);
  unix_metadata_file_type_prop!(is_fifo, bool);
  unix_metadata_file_type_prop!(is_socket, bool);

  fn file_attributes(&self) -> io::Result<u32> {
    #[cfg(windows)]
    {
      use std::os::windows::prelude::MetadataExt;
      Ok(self.0.file_attributes())
    }
    #[cfg(not(windows))]
    {
      Err(Error::new(
        ErrorKind::Unsupported,
        "file_attributes is not supported on this platform",
      ))
    }
  }
}

impl BaseFsMetadata for RealSys {
  type Metadata = RealFsMetadata;

  #[inline]
  fn base_fs_metadata(&self, path: &Path) -> Result<Self::Metadata> {
    fs::metadata(path).map(RealFsMetadata)
  }

  #[inline]
  fn base_fs_symlink_metadata(&self, path: &Path) -> Result<Self::Metadata> {
    fs::symlink_metadata(path).map(RealFsMetadata)
  }

  #[inline]
  fn base_fs_exists(&self, path: &Path) -> Result<bool> {
    fs::exists(path)
  }

  #[cfg(unix)]
  #[inline]
  fn base_fs_exists_no_err(&self, path: &Path) -> bool {
    use libc::F_OK;
    use libc::access;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
      return false;
    };

    // Safety: `access` is a system call and we ensure `c_path` is a valid C string.
    unsafe { access(c_path.as_ptr(), F_OK) == 0 }
  }
}

impl BaseFsOpen for RealSys {
  type File = RealFsFile;

  fn base_fs_open(
    &self,
    path: &Path,
    options: &OpenOptions,
  ) -> std::io::Result<Self::File> {
    let mut builder = fs::OpenOptions::new();
    if let Some(mode) = options.mode {
      #[cfg(unix)]
      {
        use std::os::unix::fs::OpenOptionsExt;
        builder.mode(mode);
      }
      #[cfg(not(unix))]
      let _ = mode;
    }
    if let Some(flags) = options.unix_custom_flags {
      #[cfg(unix)]
      {
        use std::os::unix::fs::OpenOptionsExt;
        builder.custom_flags(flags);
      }
      #[cfg(not(unix))]
      let _ = flags;
    }
    if let Some(flags) = options.windows_custom_flags {
      #[cfg(windows)]
      {
        use std::os::windows::fs::OpenOptionsExt;
        builder.custom_flags(flags);
      }
      #[cfg(not(windows))]
      let _ = flags;
    }
    if let Some(value) = options.access_mode {
      #[cfg(windows)]
      {
        use std::os::windows::fs::OpenOptionsExt;
        builder.access_mode(value);
      }
      #[cfg(not(windows))]
      let _ = value;
    }
    if let Some(value) = options.share_mode {
      #[cfg(windows)]
      {
        use std::os::windows::fs::OpenOptionsExt;
        builder.share_mode(value);
      }
      #[cfg(not(windows))]
      let _ = value;
    }
    if let Some(value) = options.attributes {
      #[cfg(windows)]
      {
        use std::os::windows::fs::OpenOptionsExt;
        builder.attributes(value);
      }
      #[cfg(not(windows))]
      let _ = value;
    }
    if let Some(value) = options.security_qos_flags {
      #[cfg(windows)]
      {
        use std::os::windows::fs::OpenOptionsExt;
        builder.security_qos_flags(value);
      }
      #[cfg(not(windows))]
      let _ = value;
    }
    builder
      .read(options.read)
      .write(options.write)
      .create(options.create)
      .truncate(options.truncate)
      .append(options.append)
      .create_new(options.create_new)
      .open(path)
      .map(RealFsFile)
  }
}

impl BaseFsRead for RealSys {
  #[inline]
  fn base_fs_read(&self, path: &Path) -> Result<Cow<'static, [u8]>> {
    fs::read(path).map(Cow::Owned)
  }
}

#[derive(Debug)]
pub struct RealFsDirEntry(fs::DirEntry);

impl FsDirEntry for RealFsDirEntry {
  type Metadata = RealFsMetadata;

  #[inline]
  fn file_name(&self) -> Cow<'_, OsStr> {
    Cow::Owned(self.0.file_name())
  }

  #[inline]
  fn file_type(&self) -> std::io::Result<FileType> {
    self.0.file_type().map(FileType::from)
  }

  #[inline]
  fn metadata(&self) -> std::io::Result<Self::Metadata> {
    self.0.metadata().map(RealFsMetadata)
  }

  #[inline]
  fn path(&self) -> Cow<'_, Path> {
    Cow::Owned(self.0.path())
  }
}

impl BaseFsReadDir for RealSys {
  type ReadDirEntry = RealFsDirEntry;

  #[inline]
  fn base_fs_read_dir(
    &self,
    path: &Path,
  ) -> std::io::Result<
    Box<dyn Iterator<Item = std::io::Result<Self::ReadDirEntry>>>,
  > {
    let iterator = fs::read_dir(path)?;
    Ok(Box::new(iterator.map(|result| result.map(RealFsDirEntry))))
  }
}

impl BaseFsReadLink for RealSys {
  fn base_fs_read_link(&self, path: &Path) -> io::Result<PathBuf> {
    fs::read_link(path)
  }
}

impl BaseFsRemoveDir for RealSys {
  #[inline]
  fn base_fs_remove_dir(&self, path: &Path) -> std::io::Result<()> {
    fs::remove_dir(path)
  }
}

impl BaseFsRemoveDirAll for RealSys {
  #[inline]
  fn base_fs_remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
    fs::remove_dir_all(path)
  }
}

impl BaseFsRemoveFile for RealSys {
  #[inline]
  fn base_fs_remove_file(&self, path: &Path) -> std::io::Result<()> {
    fs::remove_file(path)
  }
}

impl BaseFsRename for RealSys {
  #[inline]
  fn base_fs_rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
  }
}

impl BaseFsSetFileTimes for RealSys {
  #[inline]
  fn base_fs_set_file_times(
    &self,
    path: &Path,
    atime: SystemTime,
    mtime: SystemTime,
  ) -> Result<()> {
    let atime = filetime::FileTime::from_system_time(atime);
    let mtime = filetime::FileTime::from_system_time(mtime);
    filetime::set_file_times(path, atime, mtime)
  }
}

impl BaseFsSetSymlinkFileTimes for RealSys {
  #[inline]
  fn base_fs_set_symlink_file_times(
    &self,
    path: &Path,
    atime: SystemTime,
    mtime: SystemTime,
  ) -> Result<()> {
    let atime = filetime::FileTime::from_system_time(atime);
    let mtime = filetime::FileTime::from_system_time(mtime);
    filetime::set_symlink_file_times(path, atime, mtime)
  }
}

#[cfg(unix)]
impl BaseFsSetPermissions for RealSys {
  #[inline]
  fn base_fs_set_permissions(
    &self,
    path: &Path,
    mode: u32,
  ) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let permissions = fs::Permissions::from_mode(mode);
    fs::set_permissions(path, permissions)
  }
}

#[cfg(not(unix))]
impl BaseFsSetPermissions for RealSys {
  fn base_fs_set_permissions(
    &self,
    _path: &Path,
    _mode: u32,
  ) -> std::io::Result<()> {
    Err(std::io::Error::new(
      ErrorKind::Unsupported,
      "cannot set path permissions on this platform",
    ))
  }
}

impl BaseFsSymlink for RealSys {
  fn base_fs_symlink_dir(
    &self,
    original: &Path,
    link: &Path,
  ) -> std::io::Result<()> {
    #[cfg(windows)]
    {
      std::os::windows::fs::symlink_dir(original, link)
    }
    #[cfg(unix)]
    {
      std::os::unix::fs::symlink(original, link)
    }
    #[cfg(all(not(windows), not(unix)))]
    {
      _ = (original, link);
      Err(Error::new(
        ErrorKind::Unsupported,
        "Creating symlinks is not supported on this platform",
      ))
    }
  }

  fn base_fs_symlink_file(
    &self,
    original: &Path,
    link: &Path,
  ) -> std::io::Result<()> {
    #[cfg(windows)]
    {
      std::os::windows::fs::symlink_file(original, link)
    }
    #[cfg(unix)]
    {
      std::os::unix::fs::symlink(original, link)
    }
    #[cfg(all(not(windows), not(unix)))]
    {
      _ = (original, link);
      Err(Error::new(
        ErrorKind::Unsupported,
        "Creating symlinks is not supported on this platform",
      ))
    }
  }
}

impl BaseFsWrite for RealSys {
  #[inline]
  fn base_fs_write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
    fs::write(path, data)
  }
}

// ==== File System File ====

/// A wrapper type is used in order to force usages to
/// `use sys_traits::FsFile` so that the code
/// compiles under Wasm.
#[derive(Debug)]
pub struct RealFsFile(fs::File);

impl RealFsFile {
  pub fn from_raw(file: fs::File) -> Self {
    Self(file)
  }
}

impl FsFile for RealFsFile {}

impl FsFileAsRaw for RealFsFile {
  #[cfg(windows)]
  #[inline]
  fn fs_file_as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
    use std::os::windows::io::AsRawHandle;
    Some(self.0.as_raw_handle())
  }

  #[cfg(unix)]
  #[inline]
  fn fs_file_as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
    use std::os::fd::AsRawFd;
    Some(self.0.as_raw_fd())
  }
}

impl FsFileIsTerminal for RealFsFile {
  #[inline]
  fn fs_file_is_terminal(&self) -> bool {
    self.0.is_terminal()
  }
}

impl FsFileLock for RealFsFile {
  #[inline]
  fn fs_file_lock(&self, mode: FsFileLockMode) -> io::Result<()> {
    match mode {
      FsFileLockMode::Shared => self.0.lock_shared(),
      FsFileLockMode::Exclusive => self.0.lock(),
    }
  }

  #[inline]
  fn fs_file_try_lock(&self, mode: FsFileLockMode) -> io::Result<()> {
    let result = match mode {
      FsFileLockMode::Shared => self.0.try_lock_shared(),
      FsFileLockMode::Exclusive => self.0.try_lock(),
    };
    result.map_err(map_try_lock_err)
  }

  #[inline]
  fn fs_file_unlock(&self) -> io::Result<()> {
    self.0.unlock()
  }
}

fn map_try_lock_err(err: std::fs::TryLockError) -> Error {
  match err {
    std::fs::TryLockError::Error(err) => err,
    std::fs::TryLockError::WouldBlock => {
      Error::new(ErrorKind::WouldBlock, "file is already locked")
    }
  }
}

impl FsFileSetLen for RealFsFile {
  #[inline]
  fn fs_file_set_len(&self, size: u64) -> std::io::Result<()> {
    self.0.set_len(size)
  }
}

impl FsFileMetadata for RealFsFile {
  #[inline]
  fn fs_file_metadata(&self) -> io::Result<BoxedFsMetadataValue> {
    self
      .0
      .metadata()
      .map(|m| BoxedFsMetadataValue::new(RealFsMetadata(m)))
  }
}

impl FsFileSetPermissions for RealFsFile {
  #[inline]
  fn fs_file_set_permissions(&self, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let permissions = fs::Permissions::from_mode(mode);
      self.0.set_permissions(permissions)
    }
    #[cfg(not(unix))]
    {
      let _ = mode;
      Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "cannot set file permissions on this platform",
      ))
    }
  }
}

impl FsFileSetTimes for RealFsFile {
  fn fs_file_set_times(&self, times: FsFileTimes) -> io::Result<()> {
    let mut std_times = std::fs::FileTimes::new();
    if let Some(atime) = times.accessed {
      std_times = std_times.set_accessed(atime);
    }
    if let Some(mtime) = times.modified {
      std_times = std_times.set_modified(mtime);
    }
    self.0.set_times(std_times)
  }
}

impl FsFileSyncAll for RealFsFile {
  #[inline]
  fn fs_file_sync_all(&self) -> io::Result<()> {
    self.0.sync_all()
  }
}

impl FsFileSyncData for RealFsFile {
  #[inline]
  fn fs_file_sync_data(&self) -> io::Result<()> {
    self.0.sync_data()
  }
}

impl std::io::Seek for RealFsFile {
  #[inline]
  fn seek(&mut self, pos: std::io::SeekFrom) -> Result<u64> {
    self.0.seek(pos)
  }
}

impl std::io::Write for RealFsFile {
  #[inline]
  fn write(&mut self, buf: &[u8]) -> Result<usize> {
    self.0.write(buf)
  }

  #[inline]
  fn flush(&mut self) -> Result<()> {
    self.0.flush()
  }
}

impl std::io::Read for RealFsFile {
  #[inline]
  fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
    self.0.read(buf)
  }
}

// ==== System ====

impl SystemTimeNow for RealSys {
  #[inline]
  fn sys_time_now(&self) -> SystemTime {
    SystemTime::now()
  }
}

impl crate::SystemRandom for RealSys {
  #[inline]
  fn sys_random(&self, buf: &mut [u8]) -> Result<()> {
    getrandom::getrandom(buf).map_err(|err| Error::other(err.to_string()))
  }
}

impl crate::ProcessExit for RealSys {
  #[inline]
  fn process_exit(&self, code: i32) -> ! {
    std::process::exit(code)
  }
}

impl crate::ThreadSleep for RealSys {
  #[inline]
  fn thread_sleep(&self, duration: std::time::Duration) {
    std::thread::sleep(duration);
  }
}

#[cfg(unix)]
fn unix_timestamp_to_system_time(secs: i64, nsecs: i64) -> Result<SystemTime> {
  // POSIX timespec adds tv_nsec (0..1_000_000_000) forward even when tv_sec < 0
  let total_nanos = (secs as i128) * 1_000_000_000 + (nsecs as i128);
  let time = if total_nanos >= 0 {
    let nanos = total_nanos as u128;
    let secs = u64::try_from(nanos / 1_000_000_000).ok();
    let subsec_nanos = (nanos % 1_000_000_000) as u32;
    secs.and_then(|secs| {
      SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::new(secs, subsec_nanos))
    })
  } else {
    let nanos = total_nanos.unsigned_abs();
    let secs = u64::try_from(nanos / 1_000_000_000).ok();
    let subsec_nanos = (nanos % 1_000_000_000) as u32;
    secs.and_then(|secs| {
      SystemTime::UNIX_EPOCH
        .checked_sub(std::time::Duration::new(secs, subsec_nanos))
    })
  };
  time.ok_or_else(|| {
    Error::new(
      ErrorKind::InvalidData,
      "timestamp out of range for SystemTime",
    )
  })
}

#[cfg(windows)]
fn known_folder(folder_id: *const windows_sys::core::GUID) -> Option<PathBuf> {
  use std::ffi::c_void;
  use std::os::windows::ffi::OsStringExt;
  use windows_sys::Win32::Foundation::S_OK;
  use windows_sys::Win32::Globalization::lstrlenW;
  use windows_sys::Win32::System::Com::CoTaskMemFree;
  use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

  // SHGetKnownFolderPath requires freeing path_ptr even when the call fails
  struct CoTaskMemGuard(*mut u16);
  impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
      if !self.0.is_null() {
        // SAFETY: pointer was allocated by SHGetKnownFolderPath
        unsafe { CoTaskMemFree(self.0 as *mut c_void) };
      }
    }
  }

  // SAFETY: winapi calls
  unsafe {
    let mut path_ptr = std::ptr::null_mut();
    let result =
      SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut path_ptr);
    let _guard = CoTaskMemGuard(path_ptr);
    if result != S_OK || path_ptr.is_null() {
      return None;
    }
    let len = lstrlenW(path_ptr) as usize;
    let path = std::slice::from_raw_parts(path_ptr, len);
    let ostr: OsString = OsStringExt::from_wide(path);
    Some(PathBuf::from(ostr))
  }
}

#[cfg(test)]
mod test {
  use super::*;

  #[cfg(any(target_os = "windows", unix))]
  #[test]
  fn test_known_folders() {
    assert!(RealSys.env_cache_dir().is_some());
    assert!(RealSys.env_home_dir().is_some());
  }

  #[cfg(target_os = "windows")]
  #[test]
  fn test_known_folder_programs_dir() {
    // was failing on gh actions for some reason
    if std::env::var_os("CI").is_none() {
      assert!(RealSys.env_programs_dir().is_some());
    }
  }

  #[cfg(unix)]
  #[test]
  fn test_umask() {
    let original_umask = RealSys.env_umask().unwrap();
    assert_eq!(RealSys.env_set_umask(0o777).unwrap(), original_umask);
    assert_eq!(RealSys.env_set_umask(original_umask).unwrap(), 0o777);
  }

  #[cfg(target_os = "windows")]
  #[test]
  fn test_umask() {
    let err = RealSys.env_umask().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    let err = RealSys.env_set_umask(0o000).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
  }

  #[test]
  fn test_general() {
    assert!(RealSys.sys_time_now().elapsed().is_ok());
  }

  #[test]
  fn lock_file() {
    let sys = RealSys;
    let temp_dir = tempfile::tempdir().unwrap();
    let file_path = temp_dir.path().join("lock.txt");
    sys.fs_write(&file_path, "lock").unwrap();

    let mut opts = OpenOptions::new_read();
    opts.write = true;
    let file = sys.fs_open(&file_path, &opts).unwrap();
    file.fs_file_lock(FsFileLockMode::Shared).unwrap();
    file.fs_file_unlock().unwrap();
    file.fs_file_try_lock(FsFileLockMode::Shared).unwrap();
    file.fs_file_unlock().unwrap();
    file.fs_file_lock(FsFileLockMode::Exclusive).unwrap();
    let other = sys.fs_open(&file_path, &opts).unwrap();
    assert_eq!(
      other
        .fs_file_try_lock(FsFileLockMode::Exclusive)
        .unwrap_err()
        .kind(),
      ErrorKind::WouldBlock
    );
    assert_eq!(
      other
        .fs_file_try_lock(FsFileLockMode::Shared)
        .unwrap_err()
        .kind(),
      ErrorKind::WouldBlock
    );
    file.fs_file_unlock().unwrap();
    file.fs_file_try_lock(FsFileLockMode::Exclusive).unwrap();
    file.fs_file_unlock().unwrap();
  }

  #[test]
  fn test_exists_no_err() {
    assert!(RealSys.fs_exists_no_err("Cargo.toml"));
    assert!(!RealSys.fs_exists_no_err("Cargo2.toml"));

    let temp_dir = tempfile::tempdir().unwrap();
    let target = temp_dir.path().join("target.txt");
    RealSys.fs_write(&target, "data").unwrap();
    let valid_link = temp_dir.path().join("valid_link");
    let dangling_link = temp_dir.path().join("dangling_link");
    if RealSys.fs_symlink_file(&target, &valid_link).is_ok() {
      assert!(RealSys.fs_exists(&valid_link).unwrap());
      assert!(RealSys.fs_exists_no_err(&valid_link));
      RealSys
        .fs_symlink_file(temp_dir.path().join("missing.txt"), &dangling_link)
        .unwrap();
      assert!(!RealSys.fs_exists(&dangling_link).unwrap());
      assert!(!RealSys.fs_exists_no_err(&dangling_link));
      assert!(RealSys.fs_is_symlink(&dangling_link).unwrap());
    }
  }

  #[test]
  fn test_clone_file() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path();
    RealSys.fs_write(path.join("file.txt"), "data").unwrap();
    let result =
      RealSys.fs_clone_file(path.join("file.txt"), path.join("cloned.txt"));
    if cfg!(target_vendor = "apple") {
      assert!(result.is_ok());
      assert_eq!(
        RealSys.fs_read_to_string(path.join("cloned.txt")).unwrap(),
        "data"
      );
    } else {
      assert_eq!(result.unwrap_err().kind(), ErrorKind::Unsupported);
    }
  }

  #[test]
  fn test_fs_canonicalize_empty() {
    let result = RealSys.fs_canonicalize("");
    assert_eq!(result.unwrap_err().kind(), ErrorKind::NotFound);
  }

  #[cfg(not(target_os = "windows"))]
  #[test]
  fn test_env_programs_dir_non_windows() {
    assert_eq!(RealSys.env_programs_dir(), None);
  }

  #[cfg(unix)]
  #[test]
  fn test_unix_timestamp_to_system_time() {
    use std::time::Duration;

    assert_eq!(
      unix_timestamp_to_system_time(0, 0).unwrap(),
      SystemTime::UNIX_EPOCH
    );
    assert_eq!(
      unix_timestamp_to_system_time(1_700_000_000, 123_456_789).unwrap(),
      SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789)
    );
    assert_eq!(
      unix_timestamp_to_system_time(-10, 0).unwrap(),
      SystemTime::UNIX_EPOCH - Duration::from_secs(10)
    );
    assert_eq!(
      unix_timestamp_to_system_time(-1, 250_000_000).unwrap(),
      SystemTime::UNIX_EPOCH - Duration::from_millis(750)
    );
    assert_eq!(
      unix_timestamp_to_system_time(-10, 250_000_000).unwrap(),
      SystemTime::UNIX_EPOCH - Duration::new(9, 750_000_000)
    );
    // extreme values should not panic
    let _ = unix_timestamp_to_system_time(i64::MIN, 0);
    let _ = unix_timestamp_to_system_time(i64::MAX, 999_999_999);
    // values outside i64 timespec range return InvalidData
    assert_eq!(
      unix_timestamp_to_system_time(i64::MAX, 1_000_000_000)
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidData
    );
    assert_eq!(
      unix_timestamp_to_system_time(i64::MIN, -1)
        .unwrap_err()
        .kind(),
      ErrorKind::InvalidData
    );
  }

  #[cfg(unix)]
  #[test]
  fn test_changed_preserves_subsec_nanos() {
    use std::os::unix::fs::MetadataExt;
    use std::time::Duration;

    let temp_dir = tempfile::tempdir().unwrap();
    let file_path = temp_dir.path().join("file.txt");
    RealSys.fs_write(&file_path, "data").unwrap();
    let std_meta = fs::metadata(&file_path).unwrap();
    let expected = SystemTime::UNIX_EPOCH
      + Duration::new(std_meta.ctime() as u64, std_meta.ctime_nsec() as u32);
    let real_meta = RealSys.fs_metadata(&file_path).unwrap();
    assert_eq!(real_meta.changed().unwrap(), expected);
  }

  #[cfg(unix)]
  #[test]
  fn test_real_home_dir_with_env_fallback() {
    struct EmptyEnv;
    impl BaseEnvVar for EmptyEnv {
      fn base_env_var_os(&self, _key: &OsStr) -> Option<OsString> {
        None
      }
    }

    let home = real_home_dir_with_env(&EmptyEnv);
    assert!(home.is_some());
    assert!(!home.unwrap().as_os_str().is_empty());

    let dyn_env: &dyn BaseEnvVar = &EmptyEnv;
    assert!(real_home_dir_with_env(dyn_env).is_some());
  }

  #[cfg(any(target_os = "windows", unix))]
  #[test]
  fn test_real_cache_dir_with_unsized_env() {
    struct FakeEnv;
    impl BaseEnvVar for FakeEnv {
      fn base_env_var_os(&self, _key: &OsStr) -> Option<OsString> {
        None
      }
    }
    impl EnvHomeDir for FakeEnv {
      fn env_home_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from("/home/test"))
      }
    }
    trait BaseCacheEnv: BaseEnvVar + EnvHomeDir {}
    impl<T: BaseEnvVar + EnvHomeDir + ?Sized> BaseCacheEnv for T {}

    let dyn_env: &dyn BaseCacheEnv = &FakeEnv;
    let cache_dir = real_cache_dir_with_env(dyn_env);
    assert!(cache_dir.is_some());
    #[cfg(unix)]
    {
      let expected = if cfg!(target_os = "macos") {
        PathBuf::from("/home/test/Library/Caches")
      } else {
        PathBuf::from("/home/test/.cache")
      };
      assert_eq!(cache_dir, Some(expected));
    }
  }

  #[test]
  fn test_file_set_permissions() {
    let temp_dir = tempfile::tempdir().unwrap();
    let file_path = temp_dir.path().join("perm.txt");
    RealSys.fs_write(&file_path, "data").unwrap();
    let file = RealSys
      .fs_open(&file_path, &OpenOptions::new_read())
      .unwrap();
    let result = file.fs_file_set_permissions(0o644);
    if cfg!(unix) {
      assert!(result.is_ok());
    } else {
      assert_eq!(result.unwrap_err().kind(), ErrorKind::Unsupported);
    }
  }

  #[cfg(unix)]
  #[test]
  fn test_unix_custom_flags() {
    let temp_dir = tempfile::tempdir().unwrap();
    let target = temp_dir.path().join("target.txt");
    let link = temp_dir.path().join("link.txt");
    RealSys.fs_write(&target, "data").unwrap();
    RealSys.fs_symlink_file(&target, &link).unwrap();

    let mut opts = OpenOptions::new_read();
    opts.unix_custom_flags = Some(libc::O_NOFOLLOW);
    assert!(RealSys.fs_open(&link, &opts).is_err());
    assert!(RealSys.fs_open(&target, &opts).is_ok());
  }

  #[cfg(windows)]
  #[test]
  fn test_windows_custom_flags() {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let temp_dir = tempfile::tempdir().unwrap();

    assert!(
      RealSys
        .fs_open(temp_dir.path(), &OpenOptions::new_read())
        .is_err()
    );
    let mut opts = OpenOptions::new_read();
    opts.windows_custom_flags = Some(FILE_FLAG_BACKUP_SEMANTICS);
    assert!(RealSys.fs_open(temp_dir.path(), &opts).is_ok());
  }
}
