//! Roles, geographic scopes, and pure authorization decisions.
//! Keeping these decisions pure makes them unit-testable without a database;
//! the SQL list filters in `tickets.rs` mirror `scope_matches` exactly.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Application roles (stored as TEXT in `users.role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    RiskOfficer,
    SeniorRiskOfficer,
    RiskTeamLeader,
    RiskSupervisor,
    RiskAreaManager,
    RiskDepartmentManager,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::RiskOfficer => "risk_officer",
            Role::SeniorRiskOfficer => "senior_risk_officer",
            Role::RiskTeamLeader => "risk_team_leader",
            Role::RiskSupervisor => "risk_supervisor",
            Role::RiskAreaManager => "risk_area_manager",
            Role::RiskDepartmentManager => "risk_department_manager",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "risk_officer" => Some(Role::RiskOfficer),
            "senior_risk_officer" => Some(Role::SeniorRiskOfficer),
            "risk_team_leader" => Some(Role::RiskTeamLeader),
            "risk_supervisor" => Some(Role::RiskSupervisor),
            "risk_area_manager" => Some(Role::RiskAreaManager),
            "risk_department_manager" => Some(Role::RiskDepartmentManager),
            _ => None,
        }
    }

    /// Officers (incl. senior) execute assigned visits only.
    pub fn is_officer(&self) -> bool {
        matches!(self, Role::RiskOfficer | Role::SeniorRiskOfficer)
    }

    /// All management roles share the same operational permissions.
    pub fn is_management(&self) -> bool {
        !self.is_officer()
    }

    /// Only the Risk Department Manager administers user accounts.
    pub fn can_administer_users(&self) -> bool {
        matches!(self, Role::RiskDepartmentManager)
    }
}

/// One geographic scope row. `region_id`/`branch_id` NULL = wildcard downward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeoScope {
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub branch_id: Option<Uuid>,
}

/// Geography of a ticket (branch always present; region optional).
#[derive(Clone, Copy, Debug)]
pub struct TicketGeo {
    pub governorate_id: Uuid,
    pub region_id: Option<Uuid>,
    pub branch_id: Uuid,
}

/// Pure scope match. Mirrored by the `EXISTS` clause in ticket list SQL.
pub fn scope_matches(scope: &GeoScope, ticket: &TicketGeo) -> bool {
    scope.governorate_id == ticket.governorate_id
        && scope.region_id.is_none_or(|r| Some(r) == ticket.region_id)
        && scope.branch_id.is_none_or(|b| b == ticket.branch_id)
}

/// Management visibility: national scope sees everything; otherwise any scope may match.
pub fn management_can_view(is_national: bool, scopes: &[GeoScope], ticket: &TicketGeo) -> bool {
    is_national || scopes.iter().any(|s| scope_matches(s, ticket))
}

/// Whether two geographic scopes describe intersecting areas. NULL region/
/// branch are wildcards downward, so scopes overlap when they share a
/// governorate and neither narrows region/branch to a different value.
/// Mirrored by the EXISTS clause in `users.rs` directory SQL.
pub fn scopes_overlap(a: &GeoScope, b: &GeoScope) -> bool {
    a.governorate_id == b.governorate_id
        && (a.region_id.is_none() || b.region_id.is_none() || a.region_id == b.region_id)
        && (a.branch_id.is_none() || b.branch_id.is_none() || a.branch_id == b.branch_id)
}

/// Whether any scope in `a` overlaps any scope in `b`.
pub fn scope_lists_overlap(a: &[GeoScope], b: &[GeoScope]) -> bool {
    a.iter().any(|x| b.iter().any(|y| scopes_overlap(x, y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
        (
            Uuid::from_u128(1), // gov A
            Uuid::from_u128(2), // gov B
            Uuid::from_u128(3), // region A1
            Uuid::from_u128(4), // branch A1a
            Uuid::from_u128(5), // branch A1b
        )
    }

    #[test]
    fn governorate_wildcard_matches_all_branches_in_governorate() {
        let (gov_a, _, _, branch_a, branch_b) = ids();
        let scope = GeoScope {
            governorate_id: gov_a,
            region_id: None,
            branch_id: None,
        };
        assert!(scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: None,
                branch_id: branch_a
            }
        ));
        assert!(scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: Some(Uuid::from_u128(9)),
                branch_id: branch_b
            }
        ));
    }

    #[test]
    fn branch_scope_matches_only_that_branch() {
        let (gov_a, gov_b, _, branch_a, branch_b) = ids();
        let scope = GeoScope {
            governorate_id: gov_a,
            region_id: None,
            branch_id: Some(branch_a),
        };
        assert!(scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: None,
                branch_id: branch_a
            }
        ));
        assert!(!scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: None,
                branch_id: branch_b
            }
        ));
        assert!(!scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_b,
                region_id: None,
                branch_id: branch_a
            }
        ));
    }

    #[test]
    fn region_scope_rejects_other_region_and_regionless_ticket() {
        let (gov_a, _, region_a, branch_a, _) = ids();
        let scope = GeoScope {
            governorate_id: gov_a,
            region_id: Some(region_a),
            branch_id: None,
        };
        assert!(scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: Some(region_a),
                branch_id: branch_a
            }
        ));
        assert!(!scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: Some(Uuid::from_u128(8)),
                branch_id: branch_a
            }
        ));
        assert!(!scope_matches(
            &scope,
            &TicketGeo {
                governorate_id: gov_a,
                region_id: None,
                branch_id: branch_a
            }
        ));
    }

    #[test]
    fn scope_overlap_semantics() {
        let (gov_a, gov_b, region_a, branch_a, branch_b) = ids();
        let branch_scope = GeoScope {
            governorate_id: gov_a,
            region_id: Some(region_a),
            branch_id: Some(branch_a),
        };
        let same = branch_scope;
        let gov_wildcard = GeoScope {
            governorate_id: gov_a,
            region_id: None,
            branch_id: None,
        };
        let other_branch = GeoScope {
            region_id: Some(region_a),
            branch_id: Some(branch_b),
            ..branch_scope
        };
        let other_region = GeoScope {
            governorate_id: gov_a,
            region_id: Some(Uuid::from_u128(8)),
            branch_id: None,
        };
        let other_gov = GeoScope {
            governorate_id: gov_b,
            ..branch_scope
        };

        assert!(scopes_overlap(&branch_scope, &same));
        assert!(scopes_overlap(&branch_scope, &gov_wildcard));
        assert!(scopes_overlap(&gov_wildcard, &branch_scope));
        assert!(!scopes_overlap(&branch_scope, &other_branch));
        assert!(!scopes_overlap(&branch_scope, &other_region));
        assert!(!scopes_overlap(&branch_scope, &other_gov));
        assert!(scope_lists_overlap(
            &[other_branch, branch_scope],
            &[gov_wildcard]
        ));
        assert!(!scope_lists_overlap(&[other_branch], &[branch_scope]));
        assert!(!scope_lists_overlap(&[], &[branch_scope]));
        assert!(!scope_lists_overlap(&[branch_scope], &[]));
    }

    #[test]
    fn national_management_sees_everything() {
        let (gov_a, _, _, branch_a, _) = ids();
        let ticket = TicketGeo {
            governorate_id: gov_a,
            region_id: None,
            branch_id: branch_a,
        };
        assert!(management_can_view(true, &[], &ticket));
        assert!(!management_can_view(false, &[], &ticket));
    }

    #[test]
    fn role_categories() {
        assert!(Role::RiskOfficer.is_officer());
        assert!(Role::SeniorRiskOfficer.is_officer());
        assert!(!Role::SeniorRiskOfficer.is_management());
        assert!(Role::RiskTeamLeader.is_management());
        assert!(Role::RiskDepartmentManager.can_administer_users());
        assert!(!Role::RiskAreaManager.can_administer_users());
        assert_eq!(Role::parse("risk_supervisor"), Some(Role::RiskSupervisor));
        assert_eq!(Role::parse("admin"), None);
    }
}
