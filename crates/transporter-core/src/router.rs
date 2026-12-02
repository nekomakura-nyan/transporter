//! Method-aware radix tree routing.
//!
//! Patterns support static segments, `:param` and a trailing `*wildcard`:
//!
//! ```text
//! /                      -> root
//! /users/:id             -> param
//! /assets/*path          -> wildcard (must be the last segment)
//! ```
//!
//! Precedence is static > param > wildcard, with backtracking so that
//! `/users/me` can still fall back to `/users/:id` when a deeper static
//! branch does not match.

use std::collections::BTreeMap;
use std::fmt;

use transporter_abi::Method;

/// A registered route as seen by the dispatcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteMatch {
    pub route_id: u32,
    pub handler_id: u32,
    pub pattern: String,
    /// Parameters in the order they appear in the pattern.
    pub params: Vec<(String, String)>,
}

/// Result of matching a method and path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchResult {
    Found(RouteMatch),
    /// The path exists for other methods. `allow` is ordered and includes
    /// `HEAD` when `GET` is registered.
    MethodNotAllowed {
        allow: Vec<Method>,
    },
    NotFound,
    /// The path could not be normalized (bad percent encoding, `..` escape,
    /// NUL/control characters, or a missing leading slash).
    BadPath(&'static str),
}

/// Errors returned while registering a route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    InvalidPattern(String),
    DuplicateParam(String),
    Conflict { method: Method, pattern: String },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPattern(reason) => write!(f, "invalid route pattern: {reason}"),
            Self::DuplicateParam(name) => write!(f, "duplicate parameter name: {name}"),
            Self::Conflict { method, pattern } => {
                write!(f, "route already registered: {method} {pattern}")
            }
        }
    }
}

impl std::error::Error for RouteError {}

/// Method-aware router. Registration is `&mut self`; matching is `&self` so
/// the finished table can be shared behind an `Arc`.
#[derive(Clone, Debug, Default)]
pub struct Router {
    roots: BTreeMap<Method, Node>,
    next_route_id: u32,
    route_count: usize,
}

impl Router {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a route and returns its route id.
    pub fn add(
        &mut self,
        method: Method,
        pattern: &str,
        handler_id: u32,
    ) -> Result<u32, RouteError> {
        let segments = parse_pattern(pattern)?;
        let route_id = self.next_route_id;
        let leaf = Leaf {
            route_id,
            handler_id,
            pattern: pattern.to_string(),
        };
        let root = self.roots.entry(method).or_default();
        insert(root, &segments, leaf, method)?;
        self.next_route_id = self
            .next_route_id
            .checked_add(1)
            .ok_or_else(|| RouteError::InvalidPattern("too many routes".to_string()))?;
        self.route_count += 1;
        Ok(route_id)
    }

    pub fn len(&self) -> usize {
        self.route_count
    }

    pub fn is_empty(&self) -> bool {
        self.route_count == 0
    }

    /// Matches `method` and `path`. `path` must not contain a query string.
    pub fn match_request(&self, method: Method, path: &str) -> MatchResult {
        let segments = match split_path(path) {
            Ok(segments) => segments,
            Err(reason) => return MatchResult::BadPath(reason),
        };

        if let Some(found) = self.match_method(method, &segments) {
            return MatchResult::Found(found);
        }

        // HEAD falls back to GET. The adapter strips the body.
        if method == Method::Head {
            if let Some(found) = self.match_method(Method::Get, &segments) {
                return MatchResult::Found(found);
            }
        }

        let mut allow = Vec::new();
        for candidate in Method::ALL {
            if candidate == method {
                continue;
            }
            if self.match_method(candidate, &segments).is_some() {
                allow.push(candidate);
            }
        }
        if allow.contains(&Method::Get) && !allow.contains(&Method::Head) {
            allow.push(Method::Head);
        }
        allow.sort();
        allow.dedup();

        if allow.is_empty() {
            MatchResult::NotFound
        } else {
            MatchResult::MethodNotAllowed { allow }
        }
    }

    fn match_method(&self, method: Method, segments: &[String]) -> Option<RouteMatch> {
        let root = self.roots.get(&method)?;
        let mut params = Vec::new();
        let found = match_node(root, segments, 0, &mut params)?;
        Some(RouteMatch {
            route_id: found.route_id,
            handler_id: found.handler_id,
            pattern: found.pattern.clone(),
            params,
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Node {
    statics: BTreeMap<String, Node>,
    param: Option<ParamEdge>,
    wildcard: Option<WildcardEdge>,
    leaf: Option<Leaf>,
}

#[derive(Clone, Debug)]
struct ParamEdge {
    name: String,
    node: Box<Node>,
}

#[derive(Clone, Debug)]
struct WildcardEdge {
    name: String,
    leaf: Leaf,
}

#[derive(Clone, Debug)]
struct Leaf {
    route_id: u32,
    handler_id: u32,
    pattern: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    Static(String),
    Param(String),
    Wildcard(String),
}

fn parse_pattern(pattern: &str) -> Result<Vec<Segment>, RouteError> {
    if !pattern.starts_with('/') {
        return Err(RouteError::InvalidPattern(
            "pattern must start with '/'".to_string(),
        ));
    }
    if pattern == "/" {
        return Ok(Vec::new());
    }
    if pattern.ends_with('/') {
        return Err(RouteError::InvalidPattern(
            "trailing slash is not allowed".to_string(),
        ));
    }

    let mut segments = Vec::new();
    let mut params = Vec::new();
    let parts: Vec<&str> = pattern[1..].split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return Err(RouteError::InvalidPattern("empty path segment".to_string()));
        }
        let segment = if let Some(name) = part.strip_prefix(':') {
            validate_name(name)?;
            if params.iter().any(|existing: &String| existing == name) {
                return Err(RouteError::DuplicateParam(name.to_string()));
            }
            params.push(name.to_string());
            Segment::Param(name.to_string())
        } else if let Some(name) = part.strip_prefix('*') {
            if index + 1 != parts.len() {
                return Err(RouteError::InvalidPattern(
                    "wildcard must be the last segment".to_string(),
                ));
            }
            validate_name(name)?;
            Segment::Wildcard(name.to_string())
        } else {
            if part.contains(':') || part.contains('*') {
                return Err(RouteError::InvalidPattern(format!(
                    "':' and '*' are only allowed at the start of a segment: {part}"
                )));
            }
            Segment::Static((*part).to_string())
        };
        segments.push(segment);
    }
    Ok(segments)
}

fn validate_name(name: &str) -> Result<(), RouteError> {
    if name.is_empty() {
        return Err(RouteError::InvalidPattern(
            "parameter name is empty".to_string(),
        ));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(RouteError::InvalidPattern(format!(
            "parameter name must be ASCII alphanumeric or '_': {name}"
        )));
    }
    Ok(())
}

fn insert(
    node: &mut Node,
    segments: &[Segment],
    leaf: Leaf,
    method: Method,
) -> Result<(), RouteError> {
    match segments.first() {
        None => {
            if node.leaf.is_some() {
                return Err(RouteError::Conflict {
                    method,
                    pattern: leaf.pattern,
                });
            }
            node.leaf = Some(leaf);
            Ok(())
        }
        Some(Segment::Static(part)) => {
            let child = node.statics.entry(part.clone()).or_default();
            insert(child, &segments[1..], leaf, method)
        }
        Some(Segment::Param(name)) => {
            let edge = node.param.get_or_insert_with(|| ParamEdge {
                name: name.clone(),
                node: Box::default(),
            });
            if edge.name != *name {
                return Err(RouteError::Conflict {
                    method,
                    pattern: leaf.pattern,
                });
            }
            insert(&mut edge.node, &segments[1..], leaf, method)
        }
        Some(Segment::Wildcard(name)) => {
            if segments.len() != 1 {
                return Err(RouteError::InvalidPattern(
                    "wildcard must be the last segment".to_string(),
                ));
            }
            if node.wildcard.is_some() {
                return Err(RouteError::Conflict {
                    method,
                    pattern: leaf.pattern,
                });
            }
            node.wildcard = Some(WildcardEdge {
                name: name.clone(),
                leaf,
            });
            Ok(())
        }
    }
}

fn match_node<'a>(
    node: &'a Node,
    segments: &[String],
    index: usize,
    params: &mut Vec<(String, String)>,
) -> Option<&'a Leaf> {
    if index == segments.len() {
        return node.leaf.as_ref();
    }

    let segment = &segments[index];

    if let Some(child) = node.statics.get(segment) {
        if let Some(found) = match_node(child, segments, index + 1, params) {
            return Some(found);
        }
    }

    if let Some(edge) = &node.param {
        params.push((edge.name.clone(), segment.clone()));
        if let Some(found) = match_node(&edge.node, segments, index + 1, params) {
            return Some(found);
        }
        params.pop();
    }

    if let Some(edge) = &node.wildcard {
        let value = segments[index..].join("/");
        params.push((edge.name.clone(), value));
        return Some(&edge.leaf);
    }

    None
}

/// Splits and normalizes a request path into decoded segments.
///
/// - percent-decodes each segment and requires valid UTF-8
/// - collapses duplicate slashes
/// - resolves `.` and `..` (rejecting escapes above the root)
/// - rejects NUL and ASCII control characters
/// - returns `BadPath` for a trailing slash, matching strict mode
pub fn split_path(path: &str) -> Result<Vec<String>, &'static str> {
    // Defensive: callers should pass the path only, but never treat '?' as
    // part of a segment if one slips through.
    let path = path.split('?').next().unwrap_or(path);
    if !path.starts_with('/') {
        return Err("path must start with '/'");
    }
    if path.len() > 1 && path.ends_with('/') {
        return Err("trailing slash is not allowed");
    }

    let mut segments: Vec<String> = Vec::new();
    for raw in path.split('/').skip(1) {
        if raw.is_empty() {
            continue;
        }
        let decoded = percent_decode(raw)?;
        if decoded.is_empty() {
            continue;
        }
        if decoded == "." {
            continue;
        }
        if decoded == ".." {
            if segments.pop().is_none() {
                return Err("path escapes the root");
            }
            continue;
        }
        if decoded
            .chars()
            .any(|ch| ch == '\0' || ch.is_ascii_control())
        {
            return Err("control character in path");
        }
        segments.push(decoded);
    }
    Ok(segments)
}

fn percent_decode(raw: &str) -> Result<String, &'static str> {
    if !raw.contains('%') {
        return Ok(raw.to_string());
    }
    let bytes = raw.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err("truncated percent escape");
            }
            let high = hex_value(bytes[index + 1]).ok_or("invalid percent escape")?;
            let low = hex_value(bytes[index + 2]).ok_or("invalid percent escape")?;
            output.push((high << 4) | low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).map_err(|_| "path is not valid UTF-8")
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router() -> Router {
        let mut router = Router::new();
        router.add(Method::Get, "/", 1).unwrap();
        router.add(Method::Get, "/users/:id", 2).unwrap();
        router.add(Method::Get, "/users/me", 3).unwrap();
        router
            .add(Method::Get, "/users/:id/posts/:post_id", 4)
            .unwrap();
        router.add(Method::Get, "/assets/*path", 5).unwrap();
        router.add(Method::Post, "/users", 6).unwrap();
        router
    }

    #[test]
    fn matches_static_and_params() {
        assert_eq!(
            router().match_request(Method::Get, "/"),
            MatchResult::Found(RouteMatch {
                route_id: 0,
                handler_id: 1,
                pattern: "/".to_string(),
                params: vec![],
            })
        );
        assert_eq!(
            router().match_request(Method::Get, "/users/42"),
            MatchResult::Found(RouteMatch {
                route_id: 1,
                handler_id: 2,
                pattern: "/users/:id".to_string(),
                params: vec![("id".to_string(), "42".to_string())],
            })
        );
        assert_eq!(
            router().match_request(Method::Get, "/users/42/posts/7"),
            MatchResult::Found(RouteMatch {
                route_id: 3,
                handler_id: 4,
                pattern: "/users/:id/posts/:post_id".to_string(),
                params: vec![
                    ("id".to_string(), "42".to_string()),
                    ("post_id".to_string(), "7".to_string()),
                ],
            })
        );
    }

    #[test]
    fn static_beats_param() {
        assert_eq!(
            router().match_request(Method::Get, "/users/me"),
            MatchResult::Found(RouteMatch {
                route_id: 2,
                handler_id: 3,
                pattern: "/users/me".to_string(),
                params: vec![],
            })
        );
    }

    #[test]
    fn backtracks_to_param_when_static_dead_ends() {
        let mut router = Router::new();
        router.add(Method::Get, "/users/:id", 1).unwrap();
        router.add(Method::Get, "/users/me/settings", 2).unwrap();
        assert_eq!(
            router.match_request(Method::Get, "/users/me"),
            MatchResult::Found(RouteMatch {
                route_id: 0,
                handler_id: 1,
                pattern: "/users/:id".to_string(),
                params: vec![("id".to_string(), "me".to_string())],
            })
        );
    }

    #[test]
    fn wildcard_captures_remaining_segments() {
        assert_eq!(
            router().match_request(Method::Get, "/assets/css/site.css"),
            MatchResult::Found(RouteMatch {
                route_id: 4,
                handler_id: 5,
                pattern: "/assets/*path".to_string(),
                params: vec![("path".to_string(), "css/site.css".to_string())],
            })
        );
    }

    #[test]
    fn head_falls_back_to_get() {
        assert_eq!(
            router().match_request(Method::Head, "/users/me"),
            MatchResult::Found(RouteMatch {
                route_id: 2,
                handler_id: 3,
                pattern: "/users/me".to_string(),
                params: vec![],
            })
        );
    }

    #[test]
    fn method_not_allowed_lists_alternatives() {
        assert_eq!(
            router().match_request(Method::Put, "/users"),
            MatchResult::MethodNotAllowed {
                allow: vec![Method::Post]
            }
        );
        // `/users/42` exists only for GET, which also implies HEAD.
        assert_eq!(
            router().match_request(Method::Put, "/users/42"),
            MatchResult::MethodNotAllowed {
                allow: vec![Method::Get, Method::Head]
            }
        );
        assert_eq!(
            router().match_request(Method::Delete, "/users/me"),
            MatchResult::MethodNotAllowed {
                allow: vec![Method::Get, Method::Head]
            }
        );
    }

    #[test]
    fn unknown_path_is_not_found() {
        assert_eq!(
            router().match_request(Method::Get, "/nope"),
            MatchResult::NotFound
        );
    }

    #[test]
    fn duplicate_route_is_rejected() {
        let mut router = Router::new();
        router.add(Method::Get, "/a", 1).unwrap();
        assert_eq!(
            router.add(Method::Get, "/a", 2),
            Err(RouteError::Conflict {
                method: Method::Get,
                pattern: "/a".to_string()
            })
        );
    }

    #[test]
    fn param_name_conflict_is_rejected() {
        let mut router = Router::new();
        router.add(Method::Get, "/u/:id", 1).unwrap();
        assert!(matches!(
            router.add(Method::Get, "/u/:name", 2),
            Err(RouteError::Conflict { .. })
        ));
    }

    #[test]
    fn invalid_patterns_are_rejected() {
        for pattern in [
            "users",
            "/users/",
            "//users",
            "/users/*rest/more",
            "/users/:",
            "/a:b",
        ] {
            let mut router = Router::new();
            assert!(
                router.add(Method::Get, pattern, 1).is_err(),
                "expected {pattern} to be rejected"
            );
        }
    }

    #[test]
    fn duplicate_params_are_rejected() {
        let mut router = Router::new();
        assert_eq!(
            router.add(Method::Get, "/:id/:id", 1),
            Err(RouteError::DuplicateParam("id".to_string()))
        );
    }

    #[test]
    fn percent_decoding_and_normalization() {
        assert_eq!(
            split_path("/users/hello%20world").unwrap(),
            vec!["users".to_string(), "hello world".to_string()]
        );
        assert_eq!(
            split_path("/a/./b/../c").unwrap(),
            vec!["a".to_string(), "c".to_string()]
        );
        assert_eq!(
            split_path("/a//b").unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(split_path("/%2e%2e/secret"), Err("path escapes the root"));
        assert_eq!(split_path("/bad%2"), Err("truncated percent escape"));
        assert_eq!(split_path("/bad%zz"), Err("invalid percent escape"));
        assert_eq!(
            split_path("/trailing/"),
            Err("trailing slash is not allowed")
        );
    }

    #[test]
    fn encoded_slash_is_not_a_separator() {
        let mut router = Router::new();
        router.add(Method::Get, "/files/:name", 1).unwrap();
        assert_eq!(
            router.match_request(Method::Get, "/files/a%2Fb"),
            MatchResult::Found(RouteMatch {
                route_id: 0,
                handler_id: 1,
                pattern: "/files/:name".to_string(),
                params: vec![("name".to_string(), "a/b".to_string())],
            })
        );
    }
}
