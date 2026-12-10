//! Cross-crate tests from `src/core/scope.test.ts` that check `canopy-core::scope`
//! against `canopy-auth`'s `needs()` and `lane()` tables.

use canopy_auth::{CallerKind, Need, Right, lane, needs};
use canopy_core::scope::{
    SCOPE_LANE_CLOSED, SCOPED_REPO_READS, SCOPED_REPO_WRITES, scope_rule, scoped_routes,
};

#[test]
fn no_filed_repo_action_needs_more_than_a_member_holds() {
    for a in SCOPED_REPO_READS {
        let need = needs("GET", &format!("/api/repos/{a}"));
        assert!(
            matches!(need, Need::Right(Right::Read) | Need::Right(Right::Operate)),
            "GET /api/repos/{a} needed {need}"
        );
    }
    for a in SCOPED_REPO_WRITES {
        let need = needs("POST", &format!("/api/repos/{a}"));
        assert!(
            matches!(
                need,
                Need::Right(Right::Read) | Need::Right(Right::Operate) | Need::Right(Right::Shell)
            ),
            "POST /api/repos/{a} needed {need}"
        );
    }
    for key in scoped_routes() {
        let (m, p) = key.split_once(' ').unwrap();
        assert_ne!(needs(m, p), Need::Right(Right::Admin), "{key}");
    }
}

#[test]
fn every_route_an_agents_token_reaches_is_filed_or_closed_on_purpose() {
    for kind in CallerKind::ALL {
        let Some(routes) = lane(kind) else {
            continue;
        };
        for &key in routes {
            let (m, p) = key.split_once(' ').unwrap();
            let filed = scope_rule(m, p).is_some() || needs(m, p) == Need::Open;
            assert!(
                filed || SCOPE_LANE_CLOSED.contains(&key),
                "lane route {key} is neither filed in scope nor listed in SCOPE_LANE_CLOSED"
            );
        }
    }
    for &key in SCOPE_LANE_CLOSED {
        let (m, p) = key.split_once(' ').unwrap();
        assert_eq!(scope_rule(m, p), None, "{key}");
    }
}

#[test]
fn a_standing_managers_two_lane_routes_are_closed_to_a_scoped_persons_agent_and_need_a_token() {
    for key in [
        "GET /api/coordinator/status",
        "POST /api/coordinator/remember",
    ] {
        let (m, p) = key.split_once(' ').unwrap();
        assert!(
            lane(CallerKind::Coordinator).unwrap().contains(&key),
            "{key}"
        );
        assert!(SCOPE_LANE_CLOSED.contains(&key), "{key}");
        assert_eq!(scope_rule(m, p), None, "{key}");
        assert_ne!(needs(m, p), Need::Open, "{key}");
    }
}
