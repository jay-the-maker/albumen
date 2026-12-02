// SPDX-License-Identifier: Apache-2.0

//! The write gate every later tool uses.
//!
//! A write returns a plan until this process was started with `--apply` or
//! `--execute`. A name or a birthdate also waits until that call passes
//! `confirm: true`. List tools page with `limit` and `cursor`. `apply_check`
//! is one decision, not a page. Names that would remove or rename a file
//! are refused.

use serde_json::Value;

/// Why a tool name is refused, when it is one of the names that stay refused.
pub fn refused(name: &str) -> Option<&'static str> {
    match name {
        "delete" | "remove" | "unlink" | "move" | "move_verified" => {
            Some("albumen has no delete tool")
        }
        "quarantine" | "copy_verify_quarantine" => {
            Some("copy_verify_quarantine is not a default path")
        }
        _ => None,
    }
}

/// `confirm` is true only when the argument is the boolean `true`.
pub fn confirmed(arguments: &Value) -> Result<bool, String> {
    match arguments.get("confirm") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err("confirm must be true or false".to_string()),
    }
}

/// What `apply_check` and later write tools tell the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub dry_run: bool,
    pub needs_confirm: bool,
    pub applied: bool,
}

/// `needs_person` is true for a name or a birthdate.
///
/// Those stay a plan until `confirm` is true, even when `apply` is set.
pub fn decide(apply: bool, needs_person: bool, confirm: bool) -> Decision {
    if needs_person && !confirm {
        return Decision {
            dry_run: true,
            needs_confirm: true,
            applied: false,
        };
    }
    if !apply {
        return Decision {
            dry_run: true,
            needs_confirm: false,
            applied: false,
        };
    }
    Decision {
        dry_run: false,
        needs_confirm: false,
        applied: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refused_names_stay_refused_and_a_new_name_is_not() {
        for name in [
            "delete",
            "remove",
            "unlink",
            "move",
            "move_verified",
            "quarantine",
            "copy_verify_quarantine",
        ] {
            assert!(refused(name).is_some(), "{name}");
        }
        assert!(refused("apply_check").is_none());
    }

    #[test]
    fn confirm_is_only_boolean_true() {
        assert!(!confirmed(&json!({})).unwrap());
        assert!(!confirmed(&json!({"confirm": false})).unwrap());
        assert!(confirmed(&json!({"confirm": true})).unwrap());
        assert!(confirmed(&json!({"confirm": "true"})).is_err());
    }

    #[test]
    fn a_name_stays_a_plan_until_apply_and_confirm() {
        let waiting = decide(false, true, false);
        assert!(waiting.dry_run && !waiting.applied);
        let person = decide(true, true, false);
        assert!(person.dry_run && person.needs_confirm && !person.applied);
        let planned = decide(false, true, true);
        assert!(planned.dry_run && !planned.needs_confirm && !planned.applied);
        let open = decide(true, true, true);
        assert!(!open.dry_run && open.applied);
        let note = decide(true, false, false);
        assert!(note.applied);
    }
}
