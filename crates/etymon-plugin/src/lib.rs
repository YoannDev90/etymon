//! A WASM plugin host that links nothing.
//!
//! A plugin is a WebAssembly module the repository opts into by putting it in
//! `.etymon/plugins/`. The host instantiates it with an empty import set, so the
//! guest has no clock, no randomness, no filesystem and no network: determinism is
//! a property of the linker rather than a promise in this document. Fuel bounds the
//! work, a memory limit bounds the allocation, and the start function is refused,
//! so loading a module cannot run code.
//!
//! The ABI is four exports and two JSON documents. A guest exports `memory`,
//! `etymon_alloc(len) -> ptr`, `etymon_manifest() -> ptr_len` and
//! `etymon_run(ptr, len) -> ptr_len`, where the 64-bit answer packs
//! `(ptr << 32) | len`. `etymon_manifest` answers a [`Manifest`], `etymon_run`
//! answers a [`CheckResponse`]. Nothing else crosses the boundary, so a later kind
//! is another request and answer shape, not another host.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wasmi::{
    Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, WasmParams,
};

/// The ABI version the host speaks.
pub const ABI: u32 = 1;

/// The only plugin kind the host runs so far.
pub const KIND_CHECK: &str = "check";

/// What a plugin is allowed to spend.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Instructions one call may execute.
    pub fuel: u64,
    /// Bytes of linear memory the guest may hold.
    pub memory: usize,
    /// Bytes of one request or answer.
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 200_000_000,
            memory: 64 << 20,
            bytes: 8 << 20,
        }
    }
}

/// What a plugin says about itself.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The ABI the guest was written for.
    pub abi: u32,
    /// The name a report uses.
    pub name: String,
    /// What the guest can do; `check` for now.
    pub kind: String,
    /// The plugin's own version, for a report.
    #[serde(default)]
    pub version: Option<String>,
    /// One line, for `plugin list`.
    #[serde(default)]
    pub description: Option<String>,
}

/// One file handed to a checker.
#[derive(Debug, Clone, Serialize)]
pub struct FileText<'a> {
    /// The path inside the repository.
    pub path: &'a str,
    /// The file's text, lossy-decoded.
    pub text: &'a str,
}

/// The request a checker receives.
#[derive(Debug, Serialize)]
pub struct CheckRequest<'a> {
    /// Always [`ABI`].
    pub abi: u32,
    /// Always [`KIND_CHECK`].
    pub kind: &'static str,
    /// The files to inspect.
    pub files: &'a [FileText<'a>],
}

/// How bad a problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Fails the run.
    Error,
    /// Reported, but the run still succeeds.
    Warning,
}

impl Severity {
    /// The word a report prints.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// One thing a checker found.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    /// The file, as it was named in the request.
    pub path: String,
    /// The line, 1-based.
    #[serde(default)]
    pub line: Option<usize>,
    /// How bad it is.
    pub severity: Severity,
    /// A stable identifier the plugin owns.
    pub code: String,
    /// What to do about it.
    pub message: String,
}

/// What a checker answers.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResponse {
    /// The problems found, in the plugin's order.
    #[serde(default)]
    pub problems: Vec<Problem>,
}

/// Why a plugin could not be loaded or run.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be read.
    #[error("{path}: {source}")]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The bytes are not a module the runtime accepts.
    #[error("{plugin} is not a WebAssembly module: {source}")]
    Module {
        /// The plugin, by name.
        plugin: String,
        /// The runtime's reason.
        source: Box<wasmi::Error>,
    },
    /// The module wants something the host does not provide.
    #[error("{plugin} imports {imports}; the host links nothing")]
    Imports {
        /// The plugin, by name.
        plugin: String,
        /// The imports, comma separated.
        imports: String,
    },
    /// The manifest is missing or malformed.
    #[error("{plugin} has no usable manifest: {reason}")]
    Manifest {
        /// The plugin, by name.
        plugin: String,
        /// What went wrong.
        reason: String,
    },
    /// The guest was written for another ABI.
    #[error("{plugin} declares ABI {found}, the host speaks {abi}", abi = ABI)]
    Abi {
        /// The plugin, by name.
        plugin: String,
        /// The ABI the guest declares.
        found: u32,
    },
    /// The guest is a kind the host does not run.
    #[error("{plugin} is a {found} plugin; the host runs {KIND_CHECK} plugins")]
    Kind {
        /// The plugin, by name.
        plugin: String,
        /// The kind the guest declares.
        found: String,
    },
    /// The guest ran out of instructions.
    #[error("{plugin} ran out of fuel after {fuel} instructions")]
    Fuel {
        /// The plugin, by name.
        plugin: String,
        /// The budget it had.
        fuel: u64,
    },
    /// The guest trapped or broke the protocol.
    #[error("{plugin}: {reason}")]
    Guest {
        /// The plugin, by name.
        plugin: String,
        /// What happened.
        reason: String,
    },
    /// A request or an answer is larger than the limit.
    #[error("{plugin}: {what} is {len} bytes, the limit is {limit}")]
    TooLarge {
        /// The plugin, by name.
        plugin: String,
        /// Which side.
        what: &'static str,
        /// How big it was.
        len: usize,
        /// The limit.
        limit: usize,
    },
    /// The answer is not the shape the ABI defines.
    #[error("{plugin} answered something that is not a check result: {reason}")]
    Answer {
        /// The plugin, by name.
        plugin: String,
        /// What the parser said.
        reason: String,
    },
}

/// A host: one engine, one set of limits.
pub struct Host {
    engine: Engine,
    limits: Limits,
}

impl Host {
    /// A host with the given limits.
    pub fn new(limits: Limits) -> Self {
        let mut config = wasmi::Config::default();
        config.consume_fuel(true);
        config.allow_start_fn(false);
        Self {
            engine: Engine::new(&config),
            limits,
        }
    }

    /// The limits this host applies.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Loads a plugin from a file.
    pub fn load(&self, path: &Path) -> Result<Plugin, Error> {
        let bytes = std::fs::read(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plugin".to_string());
        self.load_bytes(&name, &bytes, path.to_path_buf())
    }

    /// Loads a plugin from bytes, which may be a module or its text form.
    pub fn load_bytes(&self, name: &str, bytes: &[u8], path: PathBuf) -> Result<Plugin, Error> {
        let module = Module::new(&self.engine, bytes).map_err(|source| Error::Module {
            plugin: name.to_string(),
            source: Box::new(source),
        })?;

        let imports: Vec<String> = module
            .imports()
            .map(|import| format!("{}::{}", import.module(), import.name()))
            .collect();
        if !imports.is_empty() {
            return Err(Error::Imports {
                plugin: name.to_string(),
                imports: imports.join(", "),
            });
        }

        let limits = self.limits;
        let mut store = Store::new(
            &self.engine,
            StoreLimitsBuilder::new().memory_size(limits.memory).build(),
        );
        store.limiter(|state| state);
        store.set_fuel(limits.fuel).map_err(|error| Error::Guest {
            plugin: name.to_string(),
            reason: error.to_string(),
        })?;

        let instance = Linker::new(&self.engine)
            .instantiate_and_start(&mut store, &module)
            .map_err(|error| classify(name, limits, error))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| Error::Guest {
                plugin: name.to_string(),
                reason: "exports no `memory`".to_string(),
            })?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "etymon_alloc")
            .map_err(|_| Error::Guest {
                plugin: name.to_string(),
                reason: "exports no `etymon_alloc(i32) -> i32`".to_string(),
            })?;
        let run = instance
            .get_typed_func::<(i32, i32), i64>(&store, "etymon_run")
            .map_err(|_| Error::Guest {
                plugin: name.to_string(),
                reason: "exports no `etymon_run(i32, i32) -> i64`".to_string(),
            })?;
        let manifest_fn = instance
            .get_typed_func::<(), i64>(&store, "etymon_manifest")
            .map_err(|_| Error::Guest {
                plugin: name.to_string(),
                reason: "exports no `etymon_manifest() -> i64`".to_string(),
            })?;

        let raw = call_packed(name, limits, &mut store, memory, manifest_fn, ())?;
        let manifest: Manifest = serde_json::from_slice(&raw).map_err(|error| Error::Manifest {
            plugin: name.to_string(),
            reason: error.to_string(),
        })?;
        if manifest.abi != ABI {
            return Err(Error::Abi {
                plugin: name.to_string(),
                found: manifest.abi,
            });
        }
        if manifest.kind != KIND_CHECK {
            return Err(Error::Kind {
                plugin: name.to_string(),
                found: manifest.kind.clone(),
            });
        }

        Ok(Plugin {
            manifest,
            path,
            limits,
            store,
            memory,
            alloc,
            run,
        })
    }
}

/// A loaded plugin: one instance, reused across calls.
#[derive(Debug)]
pub struct Plugin {
    manifest: Manifest,
    path: PathBuf,
    limits: Limits,
    store: Store<StoreLimits>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    run: TypedFunc<(i32, i32), i64>,
}

impl Plugin {
    /// What the plugin says about itself.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The name a report uses.
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// Where it was loaded from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs the checker over the given files.
    pub fn check(&mut self, files: &[FileText<'_>]) -> Result<Vec<Problem>, Error> {
        let name = self.manifest.name.clone();
        let body = serde_json::to_vec(&CheckRequest {
            abi: ABI,
            kind: KIND_CHECK,
            files,
        })
        .map_err(|error| Error::Guest {
            plugin: name.clone(),
            reason: format!("the request could not be encoded: {error}"),
        })?;
        if body.len() > self.limits.bytes {
            return Err(Error::TooLarge {
                plugin: name,
                what: "the request",
                len: body.len(),
                limit: self.limits.bytes,
            });
        }

        self.store
            .set_fuel(self.limits.fuel)
            .map_err(|error| Error::Guest {
                plugin: name.clone(),
                reason: error.to_string(),
            })?;

        let len = i32::try_from(body.len()).unwrap_or(i32::MAX);
        let ptr = self
            .alloc
            .call(&mut self.store, len)
            .map_err(|error| classify(&name, self.limits, error))?;
        let start = ptr as usize;
        let end = start.saturating_add(body.len());
        let memory = self.memory.data_mut(&mut self.store);
        if start == 0 || end > memory.len() {
            return Err(Error::Guest {
                plugin: name,
                reason: format!(
                    "`etymon_alloc({len})` answered {ptr}, which is outside its memory"
                ),
            });
        }
        memory[start..end].copy_from_slice(&body);

        let raw = call_packed(
            &name,
            self.limits,
            &mut self.store,
            self.memory,
            self.run,
            (ptr, len),
        )?;
        if raw.len() > self.limits.bytes {
            return Err(Error::TooLarge {
                plugin: name,
                what: "the answer",
                len: raw.len(),
                limit: self.limits.bytes,
            });
        }
        let answer: CheckResponse =
            serde_json::from_slice(&raw).map_err(|error| Error::Answer {
                plugin: name.clone(),
                reason: error.to_string(),
            })?;
        for problem in &answer.problems {
            if !files.iter().any(|file| file.path == problem.path) {
                return Err(Error::Answer {
                    plugin: name,
                    reason: format!(
                        "it reports `{}`, which was not in the request",
                        problem.path
                    ),
                });
            }
        }
        Ok(answer.problems)
    }
}

/// Calls an export that answers a packed `(ptr << 32) | len` and reads it back.
fn call_packed<P: WasmParams>(
    plugin: &str,
    limits: Limits,
    store: &mut Store<StoreLimits>,
    memory: Memory,
    function: TypedFunc<P, i64>,
    params: P,
) -> Result<Vec<u8>, Error> {
    let packed = function
        .call(&mut *store, params)
        .map_err(|error| classify(plugin, limits, error))?;
    let ptr = ((packed as u64) >> 32) as usize;
    let len = (packed as u64 & 0xffff_ffff) as usize;
    let data = memory.data(store);
    let end = ptr.saturating_add(len);
    if end > data.len() {
        return Err(Error::Guest {
            plugin: plugin.to_string(),
            reason: format!("answered {ptr} and {len}, which is outside its memory"),
        });
    }
    Ok(data[ptr..end].to_vec())
}

/// Turns a runtime failure into the error a report can print.
fn classify(plugin: &str, limits: Limits, error: wasmi::Error) -> Error {
    let text = error.to_string();
    if text.contains("fuel") {
        return Error::Fuel {
            plugin: plugin.to_string(),
            fuel: limits.fuel,
        };
    }
    Error::Guest {
        plugin: plugin.to_string(),
        reason: text,
    }
}
