//! What makes a file a plugin this cluster can run, judged once when it is
//! installed and by every node for itself.

use lockstep_types::names;
use sha2::{Digest as _, Sha256};
use wasmi::{ExternType, FuncType, Module, ValType};
use wasmparser::{ElementItems, Parser, Payload};

use crate::ask::Import;
use crate::call::{Cluster, May};
use crate::failure::{Broken, guarded, no_memory_left};
use crate::manifest::{Hook, Manifest};
use crate::{engine, limits};

/// The SHA-256 of a module: what a plugin in the state names its module by.
pub type Digest = [u8; 32];

/// The SHA-256 of `module`.
#[must_use]
pub fn digest(module: &[u8]) -> Digest {
    Sha256::digest(module).into()
}

/// Why a module is no plugin here.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unfit {
    /// The module's own doing, which every node finds alike.
    #[error("{0}")]
    Refused(String),
    /// This node's, and no judgement of the module.
    #[error(transparent)]
    Broken(#[from] Broken),
}

/// A module that was checked and compiled, ready to be asked.
pub struct Plugin {
    pub(crate) module: Module,
    /// What it imports, in the order it lists them.
    pub(crate) imports: Vec<Import>,
    manifest: Manifest,
}

impl std::fmt::Debug for Plugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugin")
            .field("manifest", &self.manifest)
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// Checks and compiles `module`, all of it, and starts it once to see
    /// that it can be started.
    ///
    /// # Errors
    ///
    /// [`Unfit::Refused`], with words for its author, when it is no plugin
    /// this cluster can run; [`Unfit::Broken`] when this node could not tell.
    pub fn new(module: &[u8]) -> Result<Self, Unfit> {
        guarded(|| Self::checked(module))?
    }

    /// What it says of itself.
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn checked(bytes: &[u8]) -> Result<Self, Unfit> {
        if bytes.len() > limits::MODULE {
            return Err(refused(format!(
                "it is {} bytes long, and a module may have {}",
                bytes.len(),
                limits::MODULE
            )));
        }
        if !bytes.starts_with(FIRST_VERSION) {
            return Err(refused(String::from(match bytes.starts_with(b"\0asm") {
                true => {
                    "it is not of WebAssembly's first version, as a plugin is: build it for the target wasm32v1-none"
                }
                false => "it is no WebAssembly module",
            })));
        }
        bounded(bytes)?;
        // All of it is judged before any of it is translated. The engine does
        // both at once, one instruction after the other, and so panics at some
        // that come after a function's end: that they do it finds last.
        let engine = engine::engine();
        let no_module = |error| unfit("it is no module this cluster can run", &error);
        Module::validate(&engine, bytes).map_err(no_module)?;
        let module = Module::new(&engine, bytes).map_err(no_module)?;
        let imports = imports(&module)?;
        memory(&module)?;
        let manifest = manifest(&module)?;
        exports(&module, &manifest)?;
        let plugin = Self {
            module,
            imports,
            manifest,
        };
        // A data segment or a table too large for its place is found when a
        // module is started, not when it is read. Nothing of it runs here.
        plugin
            .started(May::at(Hook::Place, limits::fuel::PLACE, &Nothing))
            .map_err(|error| unfit("it cannot be started", &error))?;
        Ok(plugin)
    }
}

/// What a module of WebAssembly's first version begins with. A component,
/// which some compilers make instead, says another version.
const FIRST_VERSION: &[u8] = b"\0asm\x01\0\0\0";

/// The cluster a module is started in to be judged: one with no settings.
struct Nothing;

impl Cluster for Nothing {
    fn setting(&self, _: &str) -> Option<&str> {
        None
    }
}

fn refused(why: String) -> Unfit {
    Unfit::Refused(why)
}

/// What an error of the engine makes of a module: the module's doing, but for
/// a computer with no memory left.
fn unfit(what: &str, error: &wasmi::Error) -> Unfit {
    match no_memory_left(error) {
        true => Broken(String::from("it has no memory left to judge a module")).into(),
        false => {
            // The engine breaks some of its words into lines.
            let error = error.to_string();
            let words: Vec<&str> = error.split_whitespace().collect();
            refused(format!("{what}: {}", words.join(" ")))
        }
    }
}

/// Refuses a module that has a node work for it beside its fuel: while it is
/// compiled, and as it is started anew for every call. What cannot be read is
/// left to the engine, which says why.
fn bounded(bytes: &[u8]) -> Result<(), Unfit> {
    let holds = |has: u64, what: &str, most: usize| match usize::try_from(has) {
        Ok(has) if has <= most => Ok(()),
        _ => Err(refused(format!(
            "it has {has} {what}, and a module may have {most}"
        ))),
    };
    let (mut entries, mut locals) = (0_u64, 0_u64);
    for part in Parser::new(0).parse_all(bytes) {
        match part {
            Ok(Payload::ImportSection(imports)) => {
                holds(imports.count().into(), "imports", limits::IMPORTS)?;
            }
            Ok(Payload::ExportSection(exports)) => {
                holds(exports.count().into(), "exports", limits::EXPORTS)?;
            }
            Ok(Payload::ElementSection(elements)) => {
                for element in elements.into_iter().map_while(Result::ok) {
                    entries += u64::from(match element.items {
                        ElementItems::Functions(functions) => functions.count(),
                        ElementItems::Expressions(_, functions) => functions.count(),
                    });
                }
                holds(entries, "entries for its table", limits::TABLE)?;
            }
            Ok(Payload::CodeSectionEntry(function)) => {
                let of_a_type = function.get_locals_reader().into_iter().flatten();
                for (many, _) in of_a_type.map_while(Result::ok) {
                    locals += u64::from(many);
                }
                holds(locals, "local variables", limits::LOCALS)?;
            }
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
    }
    Ok(())
}

fn imports(module: &Module) -> Result<Vec<Import>, Unfit> {
    module
        .imports()
        .map(|import| {
            let of = format!("{}.{}", import.module(), import.name());
            let known = match import.module() {
                names::IMPORTS => Import::named(import.name()),
                _ => None,
            };
            let Some(known) = known else {
                return Err(refused(format!(
                    "it imports {of}, which virtax does not have"
                )));
            };
            match import.ty() {
                ExternType::Func(ty) if *ty == known.ty() => Ok(known),
                _ => Err(refused(format!(
                    "it imports {of} as something else than it is"
                ))),
            }
        })
        .collect()
}

fn memory(module: &Module) -> Result<(), Unfit> {
    let Some(ExternType::Memory(memory)) = module.get_export(names::MEMORY) else {
        return Err(refused(format!(
            "it exports no memory under the name {}",
            names::MEMORY
        )));
    };
    const PAGE: u64 = 64 << 10;
    let most = limits::MEMORY as u64 / PAGE;
    if memory.maximum() != Some(memory.minimum()) {
        return Err(refused(format!(
            "its memory may grow, from {} pages to {}: it must have one size, so link it with --initial-memory and --max-memory alike",
            memory.minimum(),
            memory
                .maximum()
                .map_or_else(|| String::from("no bound"), |most| most.to_string()),
        )));
    }
    if memory.minimum() > most {
        return Err(refused(format!(
            "its memory has {} pages of 64 KiB, and may have {most}",
            memory.minimum()
        )));
    }
    Ok(())
}

fn manifest(module: &Module) -> Result<Manifest, Unfit> {
    let mut sections = module
        .custom_sections()
        .filter(|section| section.name() == names::MANIFEST);
    match (sections.next(), sections.next()) {
        (Some(manifest), None) => Manifest::read(manifest.data()),
        (None, _) => Err(refused(format!(
            "it has no section {}, where a plugin says what it is",
            names::MANIFEST
        ))),
        (Some(_), Some(_)) => Err(refused(format!(
            "it has more than one section {}",
            names::MANIFEST
        ))),
    }
}

/// The function a hook asks a module for.
fn asked_at(hook: Hook) -> (&'static str, FuncType) {
    let answers =
        |with: &[ValType]| FuncType::new([ValType::I32, ValType::I32], with.iter().copied());
    match hook {
        Hook::Place => (names::PLACE, answers(&[ValType::I32])),
        Hook::Init => (names::INIT, answers(&[ValType::I64])),
        Hook::Admit => (names::ADMIT, answers(&[ValType::I64])),
        Hook::Event => (names::EVENT, answers(&[])),
        Hook::Call => (names::CALL, answers(&[ValType::I64])),
    }
}

/// A module exports the functions of the hooks its manifest names, and no
/// other hook's: one its manifest forgot would never be called, and its
/// author would not know why.
fn exports(module: &Module, manifest: &Manifest) -> Result<(), Unfit> {
    let alloc = (names::ALLOC, FuncType::new([ValType::I32], [ValType::I32]));
    let wanted: Vec<(&str, FuncType)> = std::iter::once(alloc)
        .chain(manifest.hooks.iter().map(|hook| asked_at(*hook)))
        .collect();
    for (name, ty) in &wanted {
        match module.get_export(name) {
            Some(ExternType::Func(found)) if found == *ty => {}
            Some(_) => {
                return Err(refused(format!(
                    "it exports {name} as something else than it is"
                )));
            }
            None => return Err(refused(format!("it does not export {name}"))),
        }
    }
    for export in module.exports() {
        let name = export.name();
        if name.starts_with(names::PREFIX) && !wanted.iter().any(|(wanted, _)| *wanted == name) {
            return Err(refused(format!(
                "it exports {name}, and its manifest names no such hook"
            )));
        }
    }
    Ok(())
}
