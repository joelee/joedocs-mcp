//! The open event streams of the MCP Events extension: how many there may
//! be (JD-164 D-13), and how the server ends them before it stops (D-12).
//!
//! A stream has a [`Place`] until its reply has been sent whole or the
//! client is gone, not only until its handler returns, so [`Streams::end`]
//! can wait for the last message of each.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use tokio::sync::watch;
use tokio_stream::StreamExt as _;
use tokio_util::sync::CancellationToken;

/// Most streams open with one API key.
const MAX_PER_KEY: usize = 16;

/// Most streams open at all.
const MAX_OPEN: usize = 64;

/// How long a server that stops waits for its streams to end.
const END_GRACE: Duration = Duration::from_secs(2);

/// The register of open streams.
pub(super) struct Streams {
    /// How many each API key has, by the key's ID; a key with none is left
    /// out.
    open: watch::Sender<HashMap<String, usize>>,
    ending: CancellationToken,
}

/// A limit that is reached: its name for the client, and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Full {
    pub(super) limit: &'static str,
    pub(super) max: usize,
}

impl Streams {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            open: watch::channel(HashMap::new()).0,
            ending: CancellationToken::new(),
        })
    }

    /// Takes a place for a stream of the API key `key`, freed when it is
    /// dropped.
    pub(super) fn claim(self: &Arc<Self>, key: &str) -> Result<Place, Full> {
        let mut full = None;
        self.open.send_if_modified(|open| {
            let of_key = open.get(key).copied().unwrap_or_default();
            full = if of_key >= MAX_PER_KEY {
                Some(Full {
                    limit: "subscriptionsPerKey",
                    max: MAX_PER_KEY,
                })
            } else if open.values().sum::<usize>() >= MAX_OPEN {
                Some(Full {
                    limit: "subscriptions",
                    max: MAX_OPEN,
                })
            } else {
                open.insert(key.to_owned(), of_key + 1);
                None
            };
            full.is_none()
        });
        match full {
            Some(full) => Err(full),
            None => Ok(Place {
                streams: Arc::clone(self),
                key: key.to_owned(),
            }),
        }
    }

    /// Cancelled when the streams are to end.
    pub(super) fn ending(&self) -> &CancellationToken {
        &self.ending
    }

    /// Ends every stream, and waits until their last messages are sent, for
    /// at most [`END_GRACE`]: a client that does not read must not keep the
    /// server.
    pub(super) async fn end(&self) {
        self.ending.cancel();
        let mut open = self.open.subscribe();
        let all = open.wait_for(HashMap::is_empty);
        if tokio::time::timeout(END_GRACE, all).await.is_err() {
            tracing::warn!("some event streams did not end in time and are cut off");
        }
    }
}

/// One open stream's place.
pub(super) struct Place {
    streams: Arc<Streams>,
    key: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.streams.open.send_modify(|open| {
            if let Some(of_key) = open.get_mut(&self.key) {
                *of_key -= 1;
                if *of_key == 0 {
                    open.remove(&self.key);
                }
            }
        });
    }
}

/// Where a request's handler leaves its [`Place`], for the reply to keep.
#[derive(Clone, Default)]
pub(super) struct Kept(Arc<OnceLock<Place>>);

impl Kept {
    /// Keeps `place` until the reply is sent.
    pub(super) fn keep(&self, place: Place) {
        // A request opens one stream, so nothing is there yet.
        let _ = self.0.set(place);
    }
}

/// Middleware: a reply keeps the place its handler took until it is sent
/// whole, or dropped because the client is gone.
pub(super) async fn keep_place(mut request: Request, next: Next) -> Response {
    let kept = Kept::default();
    request.extensions_mut().insert(kept.clone());
    let response = next.run(request).await;
    if kept.0.get().is_none() {
        return response;
    }
    response.map(|body| {
        Body::from_stream(body.into_data_stream().map(move |data| {
            // The body owns the place, and is dropped when it is sent.
            let _ = &kept;
            data
        }))
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_key_and_the_server_have_so_many_places() {
        let streams = Streams::new();
        let mut places = Vec::new();
        for key in ["a", "b", "c", "d"] {
            for _ in 0..MAX_PER_KEY {
                places.push(streams.claim(key).ok().unwrap());
            }
            let full = streams.claim(key).err().unwrap();
            assert_eq!((full.limit, full.max), ("subscriptionsPerKey", 16));
        }
        let full = streams.claim("e").err().unwrap();
        assert_eq!((full.limit, full.max), ("subscriptions", 64));
        // One that closes frees its place, for any key.
        places.pop();
        places.push(streams.claim("e").ok().unwrap());
        assert!(streams.claim("d").is_err());
        drop(places);
        assert!(streams.open.borrow().is_empty());
    }

    #[tokio::test]
    async fn ending_waits_for_the_streams_but_not_for_ever() {
        let streams = Streams::new();
        let begun = Instant::now();
        streams.end().await;
        assert!(begun.elapsed() < END_GRACE, "none is open");

        let place = streams.claim("a").ok().unwrap();
        let ending = streams.ending().clone();
        let leaves = async {
            ending.cancelled().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let left = Instant::now();
            drop(place);
            left
        };
        let ends = async {
            streams.end().await;
            Instant::now()
        };
        let (left, ended) = tokio::join!(leaves, ends);
        assert!(ended >= left && ended - left < END_GRACE);

        let _stuck = streams.claim("a").ok().unwrap();
        let begun = Instant::now();
        streams.end().await;
        assert!(begun.elapsed() >= END_GRACE);
    }
}
