//! What a local administrator does with the listener for other computers: asks where it listens
//! (`GET /api/remote-listener`), starts it (`POST /api/remote-listener/start`) and stops it
//! (`POST /api/remote-listener/stop`).
//!
//! They need the scopes that letting a device in needs, since they decide as well who may reach
//! the server. The listener itself has none of these routes, so nobody opens, moves or closes it
//! from outside.

use std::net::SocketAddr;
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;
use tern_server_auth::remote::Reach;
use tern_server_wire::Body;

use super::StartError;
use crate::own::{Own, http};

const STATE_ROUTE: &str = "/api/remote-listener";
const START_ROUTE: &str = "/api/remote-listener/start";
const STOP_ROUTE: &str = "/api/remote-listener/stop";

const READ_SCOPE: &str = "access:read";
const WRITE_SCOPE: &str = "access:write";

/// Whether `path` controls the listener.
pub fn handles(path: &str) -> bool {
    matches!(path, STATE_ROUTE | START_ROUTE | STOP_ROUTE)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartInput {
    /// Such as `127.0.0.1:3781`, or port 0 for any that is free.
    address: String,
}

/// Answers a request on the listener for this computer to a path that [`handles`] takes.
pub async fn route(request: Request<Incoming>, own: Arc<Own>) -> Response<Body> {
    let starts = request.uri().path() == START_ROUTE;
    let scope = match (request.method(), request.uri().path()) {
        (&Method::GET, STATE_ROUTE) => READ_SCOPE,
        (&Method::POST, START_ROUTE | STOP_ROUTE) => WRITE_SCOPE,
        _ => return http::not_found(),
    };
    if let Some(refused) = http::refusal(&request, &own, Reach::Local, scope).await {
        return refused;
    }
    if scope == READ_SCOPE {
        return state(own.remote.address().await);
    }
    if !starts {
        // Its own task, so a client that hangs up does not leave it half stopped.
        let stopped = tokio::spawn(async move { own.remote.stop().await }).await;
        return stopped.map_or_else(|error| failed(&error.to_string()), |()| state(None));
    }
    let Some(body) = http::small_body(request.into_body()).await else {
        return http::schema_error();
    };
    let Ok(input) = serde_json::from_slice::<StartInput>(&body) else {
        return invalid(
            "invalid_payload",
            "Send the address to listen on, such as { \"address\": \"127.0.0.1:3781\" }.",
        );
    };
    let started = tokio::spawn(async move { own.remote.start(&own, &input.address).await }).await;
    match started {
        Ok(Ok(address)) => state(Some(address)),
        Ok(Err(why)) => refused(&why),
        Err(error) => failed(&error.to_string()),
    }
}

fn state(address: Option<SocketAddr>) -> Response<Body> {
    http::json(
        StatusCode::OK,
        &json!({
            "listening": address.is_some(),
            "address": address.map(|address| address.to_string()),
        }),
    )
}

fn refused(why: &StartError) -> Response<Body> {
    match why {
        StartError::Invalid(why) => invalid(
            "invalid_address",
            &format!("The address could not be read: {why}. Use one such as 127.0.0.1:3781."),
        ),
        StartError::NotLoopback => invalid(
            "address_not_loopback",
            "Remote clients are listened for on this computer alone, such as at 127.0.0.1:3781, \
             behind what ends TLS.",
        ),
        StartError::Elsewhere(address) => conflict(
            "already_listening",
            &format!("The server listens for remote clients on {address}. Stop that first."),
        ),
        StartError::Taken(_) => conflict(
            "address_in_use",
            "Something else listens on that address. Use another port.",
        ),
        StartError::Failed(why) => failed(why),
    }
}

fn invalid(reason: &str, detail: &str) -> Response<Body> {
    http::error(
        StatusCode::BAD_REQUEST,
        "EnvironmentRequestInvalidError",
        "invalid_request",
        reason,
        Some(detail.to_owned()),
    )
}

fn conflict(reason: &str, detail: &str) -> Response<Body> {
    http::error(
        StatusCode::CONFLICT,
        "EnvironmentRemoteListenerError",
        "remote_listener_conflict",
        reason,
        Some(detail.to_owned()),
    )
}

fn failed(why: &str) -> Response<Body> {
    tracing::warn!(%why, "could not change the listener for remote clients");
    http::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "EnvironmentInternalError",
        "internal_error",
        "remote_listener_failed",
        Some(why.to_owned()),
    )
}
