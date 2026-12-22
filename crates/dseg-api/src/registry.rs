//! The list of every method.

use crate::method::MethodInfo;
use crate::methods::*;

/// Every method of the API, by namespace.
pub static METHODS: &[MethodInfo] = &[
    MethodInfo::of::<api::ApiDescribe>(),
    MethodInfo::of::<api::ClientHello>(),
    MethodInfo::of::<probe::ProbeList>(),
    MethodInfo::of::<session::SessionOpen>(),
    MethodInfo::of::<session::SessionClose>(),
    MethodInfo::of::<session::SessionList>(),
    MethodInfo::of::<session::SessionStatus>(),
    MethodInfo::of::<session::SessionLoadImage>(),
    MethodInfo::of::<chip::ChipInfo>(),
    MethodInfo::of::<chip::ChipSearch>(),
    MethodInfo::of::<core::CoreHalt>(),
    MethodInfo::of::<core::CoreResume>(),
    MethodInfo::of::<core::CoreStep>(),
    MethodInfo::of::<core::CoreReset>(),
    MethodInfo::of::<core::CoreRunUntil>(),
    MethodInfo::of::<core::CoreRegisters>(),
    MethodInfo::of::<core::CoreWriteRegister>(),
    MethodInfo::of::<core::CoreBacktrace>(),
    MethodInfo::of::<fault::FaultDiagnose>(),
    MethodInfo::of::<breakpoint::BreakpointSet>(),
    MethodInfo::of::<breakpoint::BreakpointClear>(),
    MethodInfo::of::<breakpoint::BreakpointList>(),
    MethodInfo::of::<watchpoint::WatchpointSet>(),
    MethodInfo::of::<watchpoint::WatchpointClear>(),
    MethodInfo::of::<watchpoint::WatchpointList>(),
    MethodInfo::of::<mem::MemRead>(),
    MethodInfo::of::<mem::MemWrite>(),
    MethodInfo::of::<var::VarInspect>(),
    MethodInfo::of::<var::VarSet>(),
    MethodInfo::of::<sym::SymLookup>(),
    MethodInfo::of::<sym::SymSource>(),
    MethodInfo::of::<flash::FlashProgram>(),
    MethodInfo::of::<flash::FlashErase>(),
    MethodInfo::of::<rtt::RttRead>(),
    MethodInfo::of::<rtt::RttQuery>(),
    MethodInfo::of::<rtt::RttSend>(),
    MethodInfo::of::<rtt::RttSummary>(),
    MethodInfo::of::<events::EventsWait>(),
    MethodInfo::of::<job::JobStatus>(),
    MethodInfo::of::<job::JobWait>(),
    MethodInfo::of::<job::JobCancel>(),
    MethodInfo::of::<record::RecordQuery>(),
    MethodInfo::of::<lease::LeaseStatus>(),
    MethodInfo::of::<lease::LeaseRelease>(),
    MethodInfo::of::<lease::LeaseTake>(),
    MethodInfo::of::<confirm::ConfirmGrant>(),
    MethodInfo::of::<confirm::ConfirmList>(),
    MethodInfo::of::<resource::ResourceRead>(),
    MethodInfo::of::<server::ServerStop>(),
];

/// The method named `name`.
pub fn find(name: &str) -> Option<&'static MethodInfo> {
    METHODS.iter().find(|m| m.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_are_unique_and_namespaced() {
        let mut seen = HashSet::new();
        for m in METHODS {
            assert!(seen.insert(m.name), "{} is listed twice", m.name);
            let (ns, name) = m.name.split_once('.').expect("namespace.name");
            assert!(!ns.is_empty() && !name.is_empty(), "{}", m.name);
            assert!(
                m.name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "{} must be lower snake case",
                m.name
            );
        }
    }

    #[test]
    fn every_method_has_a_description_and_an_object_schema() {
        for m in METHODS {
            assert!(!m.summary.is_empty(), "{}", m.name);
            let description = m.description();
            assert!(
                description.len() > 20,
                "{} needs a doc comment on its params",
                m.name
            );
            let params = crate::schema::inline(m.params_schema);
            assert_eq!(
                params.get("type").and_then(|t| t.as_str()),
                Some("object"),
                "{}",
                m.name
            );
            let result = crate::schema::inline(m.result_schema);
            assert_eq!(
                result.get("type").and_then(|t| t.as_str()),
                Some("object"),
                "{}",
                m.name
            );
            let props = result
                .get("properties")
                .and_then(|p| p.as_object())
                .unwrap();
            assert!(
                props.contains_key("summary"),
                "{} result lacks summary",
                m.name
            );
        }
    }
}
