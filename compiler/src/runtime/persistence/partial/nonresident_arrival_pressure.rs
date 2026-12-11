//! Test-only pressure for a shared, nonresident arrival continuity boundary.
//! The session keeps only gesture indices; exact identities never leave the
//! boundary. No production API or source semantics are selected here.

use super::*;
use std::sync::{Arc, Mutex};

const CABINET: &str = include_str!("../../../../../examples/cabinet.elnu");
const PRESSURE_SOURCE: &str = r#"
action selectHomeRoute(route: [Int]) {
    selectHome()
    selectFolder(route)
}

state otherFolder: maybe live Folder = none

action addHomeSibling(name: String) {
    create Folder under homeFolder as sibling {
        insert sibling into homeFolder.folders
        otherFolder = sibling
    }
    through otherFolder.name = name
}

action reorderHome {
    move selectedFolder after otherFolder in homeFolder.folders
}

action roundTripHomeMembership {
    remove selectedFolder from homeFolder.folders
    insert selectedFolder into homeFolder.folders
}

action duplicateSelectedHomeOccurrence {
    insert selectedFolder into homeFolder.folders
}
"#;

#[derive(Clone, Default)]
struct MemoryProvider {
    manifest: Option<Vec<u8>>,
    backing: HashMap<Vec<u8>, Vec<u8>>,
    reject_next: bool,
}

impl PartialPersistenceProvider for MemoryProvider {
    fn load_manifest(&mut self) -> Result<Option<Vec<u8>>, RuntimeError> {
        Ok(self.manifest.clone())
    }

    fn load_backing(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, RuntimeError> {
        Ok(self.backing.get(key).cloned())
    }

    fn replace_candidate(
        &mut self,
        manifest: &[u8],
        replacements: &[(Vec<u8>, Vec<u8>)],
    ) -> Result<(), RuntimeError> {
        if std::mem::take(&mut self.reject_next) {
            return Err(RuntimeError::new("provider rejected candidate"));
        }
        let mut next = self.backing.clone();
        for (key, value) in replacements {
            next.insert(key.clone(), value.clone());
        }
        self.backing = next;
        self.manifest = Some(manifest.to_vec());
        Ok(())
    }
}

type CabinetRuntime = PartialPersistentRuntime<MemoryProvider>;

mod boundary {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct Witness {
        root: String,
        selected: String,
        indices: Vec<usize>,
        memberships: Vec<Vec<String>>,
    }

    // Cabinet-specific names are fixture configuration, not action classification.
    // Read committed state only; no residency installation or new durable metadata.
    fn observe(runtime: &mut CabinetRuntime, indices: &[usize]) -> Option<Witness> {
        let (root, _) = runtime.designation_identity_and_handle("homeFolder").ok()?;
        let (selected, _) = runtime
            .designation_identity_and_handle("selectedFolder")
            .ok()?;
        let mut current = root.clone();
        let mut memberships = Vec::new();
        for &index in indices {
            let handle = runtime.backed.get(&current)?.clone();
            let values = if identity_is_resident(&runtime.checked, &runtime.runtime, &current) {
                runtime_backing_values(&runtime.checked, &runtime.runtime, &current, &handle)
                    .ok()?
            } else {
                runtime
                    .load_action_local_backing(&current, "folders")
                    .ok()?
                    .values
            };
            let Value::Sequence { targets, .. } = values.get("folders")? else {
                return None;
            };
            current = targets.get(index)?.clone();
            memberships.push(targets.clone());
        }
        if current != selected {
            return None;
        }
        Some(Witness {
            root,
            selected,
            indices: indices.to_vec(),
            memberships,
        })
    }

    pub(super) struct Boundary {
        runtime: CabinetRuntime,
        witness: Option<Witness>,
    }

    impl Boundary {
        pub(super) fn new() -> Self {
            let checked =
                crate::check_source_with_runtime_models(&format!("{CABINET}\n{PRESSURE_SOURCE}"))
                    .unwrap();
            let mut runtime =
                PartialPersistentRuntime::open(checked, MemoryProvider::default()).unwrap();
            runtime.run_action("initialize").unwrap();
            Self {
                runtime,
                witness: None,
            }
        }

        pub(super) fn invoke(&mut self, name: &str, values: &[Value]) -> Result<(), RuntimeError> {
            self.runtime.run_action_with_values(name, values)
        }

        // Explicit gesture replacement, including two routes to the same child.
        pub(super) fn record(&mut self, indices: &[usize]) -> bool {
            self.witness = observe(&mut self.runtime, indices);
            self.witness.is_some()
        }

        // Invalid context is discarded rather than resurrected on a later commit.
        // A backing read failure also fails closed; it cannot undo a committed action.
        pub(super) fn valid(&mut self) -> bool {
            let valid = self.witness.as_ref().is_some_and(|prior| {
                observe(&mut self.runtime, &prior.indices).as_ref() == Some(prior)
            });
            if !valid {
                self.witness = None;
            }
            valid
        }

        pub(super) fn reopen(&mut self) {
            let checked =
                crate::check_source_with_runtime_models(&format!("{CABINET}\n{PRESSURE_SOURCE}"))
                    .unwrap();
            let provider = self.runtime.provider.clone();
            self.runtime = PartialPersistentRuntime::open(checked, provider).unwrap();
            self.witness = None;
        }

        pub(super) fn dormant_keys(&self) -> Vec<Vec<u8>> {
            self.runtime.dormant_backing_keys()
        }

        pub(super) fn reject_next_commit(&mut self) {
            self.runtime.provider.reject_next = true;
        }
    }
}

use boundary::Boundary;

// The same lock encloses validation, replay, and replacement for both surfaces.
// There is no check-then-act gap between competing host gestures.
struct Session {
    boundary: Boundary,
    route: Option<Vec<usize>>,
}

impl Session {
    fn new() -> Self {
        Self {
            boundary: Boundary::new(),
            route: None,
        }
    }

    fn navigate(&mut self, route: Vec<usize>) -> Result<(), RuntimeError> {
        let values = Value::ValueSequence(
            route
                .iter()
                .map(|&index| Value::Int(index as i64))
                .collect(),
        );
        self.boundary.invoke("selectHomeRoute", &[values])?;
        self.route = self.boundary.record(&route).then_some(route);
        Ok(())
    }

    fn ordinary(&mut self, name: &str, values: &[Value]) -> Result<(), RuntimeError> {
        self.boundary.invoke(name, values)?;
        if !self.boundary.valid() {
            self.route = None;
        }
        Ok(())
    }

    fn up(&mut self) -> Result<(), RuntimeError> {
        if !self.boundary.valid() {
            self.route = None;
        }
        let mut route = self
            .route
            .clone()
            .ok_or_else(|| RuntimeError::new("arrival unavailable"))?;
        route
            .pop()
            .ok_or_else(|| RuntimeError::new("already at root"))?;
        self.navigate(route)
    }
}

fn projects() -> Session {
    let mut session = Session::new();
    session
        .ordinary("createFolder", &[Value::String("Projects".into())])
        .unwrap();
    session.navigate(vec![0]).unwrap();
    session
}

#[test]
fn shared_surfaces_keep_up_after_rename_and_note_creation() {
    let mut session = projects();
    session
        .ordinary("createFolder", &[Value::String("Archive".into())])
        .unwrap();
    assert!(session.route.is_none());
    let shared = Arc::new(Mutex::new(session));
    let terminal = Arc::clone(&shared);
    let browser = Arc::clone(&shared);
    terminal.lock().unwrap().navigate(vec![0, 0]).unwrap();
    {
        let mut browser = browser.lock().unwrap();
        browser
            .ordinary("renameSelectedFolder", &[Value::String("Renamed".into())])
            .unwrap();
        browser
            .ordinary(
                "createNote",
                &[Value::String("Title".into()), Value::String("Body".into())],
            )
            .unwrap();
        assert_eq!(browser.route.as_deref(), Some(&[0, 0][..]));
    }
    let mut terminal = terminal.lock().unwrap();
    terminal.up().unwrap();
    assert_eq!(terminal.route.as_deref(), Some(&[0][..]));
}

#[test]
fn invalidation_does_not_resurrect_and_failed_actions_preserve_route() {
    let mut session = projects();
    assert!(session.ordinary("selectFolder", &[Value::Int(99)]).is_err());
    assert_eq!(session.route.as_deref(), Some(&[0][..]));
    session.boundary.reject_next_commit();
    assert!(session.ordinary("selectHome", &[]).is_err());
    assert!(session.boundary.valid());
    session.ordinary("selectHome", &[]).unwrap();
    assert!(session.route.is_none());
    session.ordinary("selectFolder", &[Value::Int(0)]).unwrap();
    assert!(session.up().is_err());
}

#[test]
fn current_state_contract_accepts_atomic_round_trip_but_rejects_reorder() {
    let mut session = projects();
    session.ordinary("roundTripHomeMembership", &[]).unwrap();
    assert_eq!(session.route.as_deref(), Some(&[0][..]));
    session
        .ordinary("addHomeSibling", &[Value::String("Other".into())])
        .unwrap();
    assert!(session.route.is_none());
    session.navigate(vec![0]).unwrap();
    session.ordinary("reorderHome", &[]).unwrap();
    assert!(session.up().is_err());
}

#[test]
fn duplicate_gesture_replaces_route_even_when_selection_is_same() {
    let mut session = projects();
    session
        .ordinary("duplicateSelectedHomeOccurrence", &[])
        .unwrap();
    assert!(session.route.is_none());
    session.navigate(vec![0]).unwrap();
    session.navigate(vec![1]).unwrap();
    assert_eq!(session.route.as_deref(), Some(&[1][..]));
    assert!(session.boundary.valid());
    session.up().unwrap();
    assert_eq!(session.route.as_deref(), Some(&[][..]));
}

#[test]
fn dormant_ancestors_stay_dormant_during_capture_validation_and_up() {
    let mut session = projects();
    session
        .ordinary("createFolder", &[Value::String("Archive".into())])
        .unwrap();
    session.boundary.reopen();
    session.route = None;
    let before = session.boundary.dormant_keys();
    assert!(!before.is_empty());
    session.navigate(vec![0, 0]).unwrap();
    assert_eq!(session.route.as_deref(), Some(&[0, 0][..]));
    assert_eq!(session.boundary.dormant_keys(), before);
    session
        .ordinary("renameSelectedFolder", &[Value::String("Renamed".into())])
        .unwrap();
    assert!(session.boundary.valid());
    assert_eq!(session.boundary.dormant_keys(), before);
    session.up().unwrap();
    assert_eq!(session.boundary.dormant_keys(), before);
    assert_eq!(session.route.as_deref(), Some(&[0][..]));
}
