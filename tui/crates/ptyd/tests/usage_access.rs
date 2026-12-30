mod control_common;

use control_common::{error, Harness};
use session_core::api::{ErrorCode, Request, Response, MACHINE_CLIENT};
use session_core::usage::{UsageQuery, UsageSettings};

#[test]
fn local_user_can_configure_and_query_persisted_usage() {
    let mut h = Harness::new();
    let user = h.user.clone();
    let session = h.create(Some("test"));
    let session_caller = h.session_caller(&session.id);
    let mut machine_caller = h.user.clone();
    machine_caller.client = MACHINE_CLIENT.to_string();

    let settings = UsageSettings {
        enabled: true,
        retention_days: 30,
    };
    assert!(matches!(
        h.handle(
            &user,
            Request::UsageConfigure {
                settings: settings.clone(),
            },
        ),
        Response::Ok
    ));

    let query = UsageQuery {
        from_ms: 0,
        to_ms: 1000,
        ..UsageQuery::default()
    };
    assert!(matches!(
        h.handle(
            &user,
            Request::UsageQuery {
                query: query.clone(),
            },
        ),
        Response::Usage { .. }
    ));

    for caller in [&session_caller, &machine_caller] {
        let response = h.handle(
            caller,
            Request::UsageQuery {
                query: query.clone(),
            },
        );
        assert_eq!(error(response).code, ErrorCode::PermissionDenied);

        let response = h.handle(
            caller,
            Request::UsageConfigure {
                settings: settings.clone(),
            },
        );
        assert_eq!(error(response).code, ErrorCode::PermissionDenied);
    }

    h.restart();

    let response = h.handle(
        &user,
        Request::UsageQuery {
            query: query.clone(),
        },
    );
    match response {
        Response::Usage { report } => {
            assert!(report.enabled);
            assert_eq!(report.retention_days, 30);
        }
        _ => panic!("expected usage report after restart"),
    }
}
