//! The method trait and the registry of every method.

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::tier::Tier;

/// One API method: its parameters are the implementing type, its result is [`Method::Output`].
///
/// The doc comment on the parameter type becomes the method's description in the schema,
/// so it is written for the caller: what the method does, when to use it, and what it
/// costs.
pub trait Method: Serialize + DeserializeOwned + JsonSchema + Send + Sync + 'static {
    /// Wire name, such as "core.run_until".
    const NAME: &'static str;
    /// Tier of the method. Some methods raise it for some parameters; see [`Method::tier`].
    const TIER: Tier;
    /// One line for method lists.
    const SUMMARY: &'static str;
    /// Whether repeating the call with the same parameters has no further effect.
    const IDEMPOTENT: bool = false;
    /// The result.
    type Output: Serialize + DeserializeOwned + JsonSchema + Send + 'static;

    /// The tier of this particular call. Defaults to [`Method::TIER`].
    fn tier(&self) -> Tier {
        Self::TIER
    }
}

/// Static description of a method, for listings, schemas and tool generation.
#[derive(Clone, Copy)]
pub struct MethodInfo {
    /// Wire name.
    pub name: &'static str,
    /// Lowest tier a call can have.
    pub tier: Tier,
    /// One line for method lists.
    pub summary: &'static str,
    /// Whether repeating a call has no further effect.
    pub idempotent: bool,
    /// Schema of the parameters.
    pub params_schema: fn(&mut SchemaGenerator) -> Schema,
    /// Schema of the result.
    pub result_schema: fn(&mut SchemaGenerator) -> Schema,
}

impl std::fmt::Debug for MethodInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MethodInfo")
            .field("name", &self.name)
            .field("tier", &self.tier)
            .finish_non_exhaustive()
    }
}

fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

impl MethodInfo {
    /// The description of `M`.
    pub const fn of<M: Method>() -> Self {
        MethodInfo {
            name: M::NAME,
            tier: M::TIER,
            summary: M::SUMMARY,
            idempotent: M::IDEMPOTENT,
            params_schema: schema_of::<M>,
            result_schema: schema_of::<M::Output>,
        }
    }

    /// The namespace, such as "core" for "core.halt".
    pub fn namespace(&self) -> &'static str {
        self.name.split_once('.').map_or(self.name, |(ns, _)| ns)
    }

    /// The method's long description: the doc comment of its parameter type.
    pub fn description(&self) -> String {
        let schema = crate::schema::inline(self.params_schema);
        schema
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or(self.summary)
            .to_owned()
    }
}

/// Declares that a parameter type is the method `$name`.
macro_rules! method {
    ($params:ty => $name:literal, $tier:ident, $output:ty, $summary:literal $(, idempotent = $idem:literal)?) => {
        impl $crate::method::Method for $params {
            const NAME: &'static str = $name;
            const TIER: $crate::tier::Tier = $crate::tier::Tier::$tier;
            const SUMMARY: &'static str = $summary;
            $(const IDEMPOTENT: bool = $idem;)?
            type Output = $output;
        }
    };
}
pub(crate) use method;
