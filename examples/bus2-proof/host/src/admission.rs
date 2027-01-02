//! Admission-like check, before anything is compiled or instantiated: a guest
//! may import only the interfaces of the packages that Home offers to apps, at
//! their one version, and the proof's own credentials. Anything else is refused
//! with a named reason.

use wasmparser::{ComponentTypeRef, Encoding, Parser, Payload};
use wasmtime::component::Component;
use wasmtime::Engine;

/// The packages a guest may import from, and the version of each.
pub const PACKAGES: [(&str, &str); 4] = [
    ("elastos:core", "0.1.0"),
    ("elastos:ui", "0.2.0"),
    ("elastos:modules", "0.1.0"),
    ("elastos:bus2-proof", "0.1.0"),
];
/// Their interfaces.
pub const V2_INTERFACES: [&str; 10] = [
    "elastos:core/types@0.1.0",
    "elastos:core/runtime@0.1.0",
    "elastos:core/identity@0.1.0",
    "elastos:core/capabilities@0.1.0",
    "elastos:core/providers@0.1.0",
    "elastos:core/clock@0.1.0",
    "elastos:core/random@0.1.0",
    "elastos:ui/ui@0.2.0",
    "elastos:modules/modules@0.1.0",
    "elastos:bus2-proof/credentials@0.1.0",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Not a component (for example a core module).
    NotAComponent,
    /// The bytes do not parse or do not validate.
    Malformed(String),
    /// A top-level import of a core module.
    CoreModuleImport(String),
    /// Any `wasi:*` import.
    WasiImport(String),
    /// An import of another package, a plain name, or another version of one of
    /// the packages.
    OutsideBusV2(String),
    /// Imports from both Bus v1 and Bus v2.
    MixedBusVersions { v1: String, v2: String },
    /// An interface that its package does not have.
    UnknownBusInterface(String),
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotAComponent => "not_a_component",
            Refusal::Malformed(_) => "malformed",
            Refusal::CoreModuleImport(_) => "core_module_import",
            Refusal::WasiImport(_) => "wasi_import",
            Refusal::OutsideBusV2(_) => "outside_bus_v2",
            Refusal::MixedBusVersions { .. } => "mixed_bus_versions",
            Refusal::UnknownBusInterface(_) => "unknown_bus_interface",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotAComponent => write!(
                f,
                "{}: expected a component, not a core module",
                self.code()
            ),
            Refusal::Malformed(why) => write!(f, "{}: {why}", self.code()),
            Refusal::CoreModuleImport(name) => {
                write!(
                    f,
                    "{}: imports the core module {name:?}; a guest imports only bus interfaces",
                    self.code()
                )
            }
            Refusal::WasiImport(name) | Refusal::OutsideBusV2(name) => {
                write!(
                    f,
                    "{}: imports {name:?}; only the interfaces of Home's packages are allowed",
                    self.code()
                )
            }
            Refusal::MixedBusVersions { v1, v2 } => {
                write!(
                    f,
                    "{}: imports both {v1:?} and {v2:?}; a guest uses one bus version",
                    self.code()
                )
            }
            Refusal::UnknownBusInterface(name) => {
                write!(
                    f,
                    "{}: {name:?} is not an interface of its package",
                    self.code()
                )
            }
        }
    }
}

/// Whether `<package>/<interface>@<version>` names one of the packages.
fn of_a_package(name: &str) -> bool {
    let Some((package, version)) = name
        .split_once('/')
        .and_then(|(package, rest)| Some((package, rest.split_once('@')?.1)))
    else {
        return false;
    };
    PACKAGES.contains(&(package, version))
}

/// The component's top-level import names, if every one is allowed.
pub fn check_imports(bytes: &[u8]) -> Result<Vec<String>, Refusal> {
    let mut depth = 0usize;
    let mut imports = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|err| Refusal::Malformed(err.to_string()))?;
        match payload {
            Payload::Version { encoding, .. } if depth == 0 && encoding != Encoding::Component => {
                return Err(Refusal::NotAComponent);
            }
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let import = import.map_err(|err| Refusal::Malformed(err.to_string()))?;
                    let name = import.name.name.to_string();
                    if matches!(import.ty, ComponentTypeRef::Module(_)) {
                        return Err(Refusal::CoreModuleImport(name));
                    }
                    imports.push(name);
                }
            }
            _ => {}
        }
    }

    let v1 = imports
        .iter()
        .find(|name| name.starts_with("elastos:bus/") && name.contains("@1."));
    let v2 = imports.iter().find(|name| of_a_package(name));
    if let (Some(v1), Some(v2)) = (v1, v2) {
        return Err(Refusal::MixedBusVersions {
            v1: v1.clone(),
            v2: v2.clone(),
        });
    }
    for name in &imports {
        if name.starts_with("wasi:") {
            return Err(Refusal::WasiImport(name.clone()));
        }
        if !of_a_package(name) {
            return Err(Refusal::OutsideBusV2(name.clone()));
        }
        if !V2_INTERFACES.contains(&name.as_str()) {
            return Err(Refusal::UnknownBusInterface(name.clone()));
        }
    }
    Ok(imports)
}

/// Checks the imports, then compiles. Nothing is instantiated here.
pub fn admit(engine: &Engine, bytes: &[u8]) -> Result<Component, Refusal> {
    check_imports(bytes)?;
    Component::new(engine, bytes).map_err(|err| Refusal::Malformed(format!("{err:#}")))
}
