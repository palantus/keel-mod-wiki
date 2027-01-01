use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{ConnectInfo, DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use keel_core::AppState;
use serde::Deserialize;

use super::{api_error, normalize_page_id};

const MAX_GENERATED_ID_SUFFIX_ATTEMPTS: u64 = 100;
const ID_GENERATION_RATE_LIMIT: usize = 30;
const ID_GENERATION_RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_TRACKED_ID_CLIENTS: usize = 16_384;
const MAX_CONCURRENT_ID_GENERATIONS: usize = 8;

#[derive(Clone, Default)]
struct IdGenerationLimiter {
    state: Arc<Mutex<IdGenerationRateState>>,
    active: Arc<AtomicUsize>,
}

#[derive(Default)]
struct IdGenerationRateState {
    attempts: HashMap<IpAddr, VecDeque<Instant>>,
    insertion_order: VecDeque<IpAddr>,
}

impl IdGenerationLimiter {
    fn admit(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.attempts.contains_key(&ip) {
            while state.attempts.len() >= MAX_TRACKED_ID_CLIENTS {
                let Some(expired_ip) = state.insertion_order.pop_front() else {
                    break;
                };
                state.attempts.remove(&expired_ip);
            }
            state.insertion_order.push_back(ip);
        }

        let attempts = state.attempts.entry(ip).or_default();
        while attempts.front().is_some_and(|attempt| {
            attempt
                .checked_add(ID_GENERATION_RATE_WINDOW)
                .is_some_and(|end| end <= now)
        }) {
            attempts.pop_front();
        }
        if attempts.len() >= ID_GENERATION_RATE_LIMIT {
            let wait = attempts
                .front()
                .and_then(|attempt| attempt.checked_add(ID_GENERATION_RATE_WINDOW))
                .map(|end| end.saturating_duration_since(now))
                .unwrap_or(ID_GENERATION_RATE_WINDOW);
            return Err(wait);
        }
        attempts.push_back(now);
        Ok(())
    }

    fn try_enter(&self) -> Option<IdGenerationGuard> {
        let mut active = self.active.load(Ordering::Acquire);
        loop {
            if active >= MAX_CONCURRENT_ID_GENERATIONS {
                return None;
            }
            match self.active.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(IdGenerationGuard(self.active.clone())),
                Err(actual) => active = actual,
            }
        }
    }
}

struct IdGenerationGuard(Arc<AtomicUsize>);

impl Drop for IdGenerationGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn enforce_limits(
    State(limiter): State<IdGenerationLimiter>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    let ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(address)| address.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    if let Some(wait) = limiter.admit(ip, Instant::now()).err() {
        return too_many_requests(wait);
    }
    let Some(_guard) = limiter.try_enter() else {
        return too_many_requests(ID_GENERATION_RATE_WINDOW);
    };
    next.run(request).await
}

fn too_many_requests(wait: Duration) -> Response {
    let seconds = wait
        .as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0))
        .max(1);
    let mut response = api_error(StatusCode::TOO_MANY_REQUESTS, "Too many Wiki ID requests");
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        response
            .headers_mut()
            .insert(axum::http::header::RETRY_AFTER, value);
    }
    response
}

fn candidates(original: &str) -> Vec<String> {
    let mut candidates = Vec::with_capacity(MAX_GENERATED_ID_SUFFIX_ATTEMPTS as usize + 1);
    candidates.push(original.to_owned());
    candidates.extend(
        (1..=MAX_GENERATED_ID_SUFFIX_ATTEMPTS).map(|suffix| format!("{original}-{suffix}")),
    );
    candidates
}

fn find_available(candidates: &[String], occupied: &HashSet<String>) -> Option<String> {
    candidates
        .iter()
        .find(|candidate| !occupied.contains(*candidate))
        .cloned()
}

#[derive(Deserialize)]
struct GenerateIdRequest {
    id: String,
    #[serde(rename = "ensureNew")]
    ensure_new: Option<bool>,
}

async fn generate_id(
    State(state): State<AppState>,
    Json(request): Json<GenerateIdRequest>,
) -> Response {
    let original = normalize_page_id(&request.id);
    if original.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Id not provided");
    }
    if request.ensure_new == Some(true) {
        let candidates = candidates(&original);
        let occupied =
            match sqlx::query_scalar::<_, String>("SELECT id FROM wiki_pages WHERE id = ANY($1)")
                .bind(&candidates)
                .fetch_all(&state.pool)
                .await
            {
                Ok(occupied) => occupied.into_iter().collect::<HashSet<_>>(),
                Err(_) => {
                    return api_error(StatusCode::SERVICE_UNAVAILABLE, "Wiki service unavailable");
                }
            };
        if let Some(id) = find_available(&candidates, &occupied) {
            return Json(id).into_response();
        }
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Wiki ID suffix limit exceeded",
        );
    }
    Json(original).into_response()
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/wiki/generate-id", post(generate_id))
        .route("/wiki/generate-id/", post(generate_id))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route_layer(axum::middleware::from_fn_with_state(
            IdGenerationLimiter::default(),
            enforce_limits,
        ))
}

#[cfg(test)]
mod tests {
    use super::{
        ID_GENERATION_RATE_LIMIT, ID_GENERATION_RATE_WINDOW, IdGenerationLimiter,
        MAX_CONCURRENT_ID_GENERATIONS, MAX_GENERATED_ID_SUFFIX_ATTEMPTS, candidates,
        find_available, too_many_requests,
    };
    use std::{
        collections::HashSet,
        net::IpAddr,
        time::{Duration, Instant},
    };

    #[test]
    fn occupied_suffixes_exhaust_at_the_configured_bound() {
        let original = "public-page";
        let candidates = candidates(original);
        let occupied = candidates.iter().cloned().collect::<HashSet<_>>();

        assert!(find_available(&candidates, &occupied).is_none());
        assert_eq!(
            candidates.len(),
            MAX_GENERATED_ID_SUFFIX_ATTEMPTS as usize + 1
        );
        assert_eq!(candidates.first().map(String::as_str), Some(original));
        assert_eq!(
            candidates.last().map(String::as_str),
            Some("public-page-100")
        );

        let occupied = candidates[..candidates.len() - 1]
            .iter()
            .cloned()
            .collect::<HashSet<_>>();
        assert_eq!(
            find_available(&candidates, &occupied).as_deref(),
            Some("public-page-100")
        );
    }

    #[test]
    fn rate_limit_is_per_peer_and_expires() {
        let limiter = IdGenerationLimiter::default();
        let first: IpAddr = "192.0.2.10".parse().unwrap();
        let second: IpAddr = "192.0.2.11".parse().unwrap();
        let start = Instant::now();

        for _ in 0..ID_GENERATION_RATE_LIMIT {
            limiter.admit(first, start).unwrap();
        }
        assert!(limiter.admit(first, start).is_err());
        limiter.admit(second, start).unwrap();
        limiter
            .admit(first, start + ID_GENERATION_RATE_WINDOW)
            .unwrap();
    }

    #[test]
    fn concurrency_limit_releases_on_drop() {
        let limiter = IdGenerationLimiter::default();
        let mut guards = (0..MAX_CONCURRENT_ID_GENERATIONS)
            .map(|_| limiter.try_enter().expect("within concurrency limit"))
            .collect::<Vec<_>>();

        assert!(limiter.try_enter().is_none());
        guards.pop();
        assert!(limiter.try_enter().is_some());
    }

    #[test]
    fn limit_response_is_retryable_429() {
        let response = too_many_requests(Duration::from_secs(3));

        assert_eq!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .unwrap(),
            "3"
        );
    }
}
