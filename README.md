# `sys_traits`

Trait per function for system related functionality.

Write functions that specify only the system functions they need.

```rs
use std::path::Path;

use sys_traits::FsWrite;
use sys_traits::SystemRandom;

pub fn write_random_data<TSys: FsWrite + SystemRandom>(
  sys: &TSys,
  file_path: &Path,
) -> std::io::Result<()> {
  let mut buf = [0u8; 16];
  sys.sys_random(&mut buf)?;
  sys.fs_write(file_path, buf)
}
```

Now a caller only needs to provide a type that implements those two functions.

## `#[sys_traits::auto_impl]`

Use the `#[sys_traits::auto_impl]` macro to reduce boilerplate when wanting to
automatically implement a trait for `T` when `T` implements the required traits.

This is useful for aliasing and reducing verbosity when using this crate.

```diff
+#[sys_traits::auto_impl]
pub trait WriteRandomDataSys: FsWrite + SystemRandom
{
}

-impl<T> WriteRandomDataSys for T where T: FsWrite + SystemRandom
-{
-}
```

## Implementations

Comes with two implementations that implement all the traits.

- `sys_traits::impls::RealSys` - A real implementation of the current system
  (requires the `real` feature).
  - Works with Wasm in Deno and Node.js (requires the `wasm` feature).
- `sys_traits::impls::InMemorySys` - An in-memory system useful for testing
  (requires the `memory` feature).

## Features

No features are enabled by default.

- `real` - Enables `RealSys` and its native platform dependencies.
- `memory` - Enables `InMemorySys`.
- `wasm` - Enables the `RealSys` Wasm implementation for Deno and Node.js
  (enables `real`).
- `strip_unc` - Strips Windows verbatim UNC prefixes (`\\?\`) from canonicalized
  paths in `RealSys`.
- `serde` - Derives `serde::Deserialize` on `OpenOptions` and
  `CreateDirOptions`.
- `serde_json` - Enables `InMemorySys::fs_insert_json` when `memory` is also
  enabled (enables `serde`).

## Instance-scoped current directory

Use `CwdSys` to give a system instance a logical current directory without
changing the process current directory. Clones of the wrapper share current
directory changes.

```rs
use sys_traits::EnvSetCurrentDir;
use sys_traits::FsRead;
use sys_traits::impls::CwdSys;
use sys_traits::impls::RealSys;

let sys = CwdSys::new(RealSys)?;
sys.env_set_current_dir("/project")?;
let config = sys.fs_read("deno.json")?;
```

To start at a specific directory instead of the inner system's current
directory, use `CwdSys::new_with_cwd(RealSys, "/project")`.

## Creating an implementation

To create an implementation you must implement the traits; however, some traits
require implementing `Base<TraitName>` traits instead. For example, instead of
implementing `FsWrite`, you must implement `BaseFsWrite`:

```rs
pub struct MyCustomFileSystem;

impl sys_traits::BaseFsWrite for MyCustomFileSystem {
  fn base_fs_write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
    // ...
  }
}
```

The `sys_traits::FsWrite` trait gets automatically implemented for this as its
definition is:

```rs
pub trait FsWrite: BaseFsWrite {
  #[inline]
  fn fs_write(
    &self,
    path: impl AsRef<Path>,
    data: impl AsRef<[u8]>,
  ) -> std::io::Result<()> {
    self.base_fs_write(path.as_ref(), data.as_ref())
  }
}

impl<T: BaseFsWrite + ?Sized> FsWrite for T {}
```

There's two reasons for this:

1. You can't box traits with `impl ...`.
2. By design it limits code generation of multiple kinds of `impl AsRef<Path>`
   and `impl AsRef<[u8]>` to only being a single statement.

## Error Context

By default, filesystem errors don't include path information:

```
No such file or directory (os error 2)
```

Use `.with_paths_in_errors()` to wrap operations with context that includes the
operation name and path:

```rs
use sys_traits::PathsInErrorsExt;
use sys_traits::impls::RealSys;

let sys = RealSys;

// returns: "failed to read '/path/to/file': No such file or directory (os error 2)"
sys.with_paths_in_errors().fs_read("/path/to/file")?;
```

The returned `io::Error` preserves the original error kind and can be downcast
to `OperationError` for programmatic access:

```rs
use std::path::PathBuf;

use sys_traits::OperationError;
use sys_traits::OperationErrorKind;

let err = sys.with_paths_in_errors().fs_read("/nonexistent").unwrap_err();

// error kind is preserved
assert_eq!(err.kind(), std::io::ErrorKind::NotFound);

// downcast for programmatic access
if let Some(op_err) = err.get_ref().and_then(|e| e.downcast_ref::<OperationError>()) {
  assert_eq!(op_err.operation(), "read");
  assert_eq!(
    op_err.kind(),
    &OperationErrorKind::WithPath(PathBuf::from("/nonexistent"))
  );
}
```
