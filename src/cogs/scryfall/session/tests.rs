use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::*;

type Log = Arc<Mutex<Vec<String>>>;

/// A fake Scryfall: 60 dragons, Lightning Bolt with 13 prints, and a two-sided Delver.
async fn fake_scryfall() -> (Api, Log) {
    async fn named(
        State(log): State<Log>,
        Query(params): Query<HashMap<String, String>>,
    ) -> Response {
        log.lock().unwrap().push("named".into());
        let set = params.get("set").map(String::as_str);
        let exact = params.get("exact").map(|n| n.to_lowercase());
        let fuzzy = params.get("fuzzy").map(|n| n.to_lowercase());
        match (exact.as_deref(), fuzzy.as_deref()) {
            (Some("lightning bolt"), _) if set != Some("lea") => {
                axum::Json(bolt(if set.is_some() { 3 } else { 0 })).into_response()
            }
            (Some("delver of secrets"), _) => axum::Json(delver()).into_response(),
            (None, Some("lightnig bolt" | "lightning bolt")) => axum::Json(bolt(0)).into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }
    async fn search(
        State(log): State<Log>,
        Query(params): Query<HashMap<String, String>>,
    ) -> Response {
        let page: usize = params["page"].parse().unwrap();
        log.lock()
            .unwrap()
            .push(format!("search {} p{page}", params["q"]));
        let (all, per_page): (Vec<Value>, usize) = match params["q"].as_str() {
            "t:dragon" => (
                (0..60).map(|i| card(&format!("Dragon {i}"), i)).collect(),
                25,
            ),
            "(t:dragon) set:m10" => (
                (0..2).map(|i| card(&format!("Dragon {i}"), i)).collect(),
                25,
            ),
            "one dragon" => (vec![card("Dragon 7", 7)], 25),
            "oracleid:bolt" => ((0..13).map(bolt).collect(), 25),
            "oracleid:bolt set:m10" => (vec![bolt(3)], 25),
            "oracleid:Dragon 1" | "oracleid:Dragon 1 set:m10" => (vec![card("Dragon 1", 1)], 25),
            "foo:bar" => {
                let error =
                    json!({"object": "error", "details": "Unknown keyword \u{201c}foo\u{201d}."});
                return (StatusCode::BAD_REQUEST, axum::Json(error)).into_response();
            }
            "slow down" => return StatusCode::TOO_MANY_REQUESTS.into_response(),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        axum::Json(json!({
            "total_cards": all.len(),
            "has_more": all.len() > page * per_page,
            "data": all.chunks(per_page).nth(page - 1).unwrap(),
        }))
        .into_response()
    }
    async fn sets() -> Response {
        axum::Json(json!({"data": [
            {"code": "m10", "name": "Magic 2010", "set_type": "core"},
            {"code": "lea", "name": "Limited Edition Alpha", "set_type": "core"},
        ]}))
        .into_response()
    }

    let log = Log::default();
    let app = axum::Router::new()
        .route("/cards/named", axum::routing::get(named))
        .route("/cards/search", axum::routing::get(search))
        .route("/sets", axum::routing::get(sets))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (Api::build(&base, 1000, 1000), log)
}

fn card(name: &str, i: usize) -> Value {
    json!({
        "id": format!("{name}-{i}"), "oracle_id": name, "name": name,
        "scryfall_uri": "https://scryfall.com/card/x", "released_at": "2009-07-17",
        "type_line": "Creature — Dragon", "mana_cost": "{4}{R}{R}", "set": "m10",
        "set_name": "Magic 2010", "collector_number": i.to_string(), "artist": "An Artist",
        "lang": "en", "border_color": "black",
        "image_uris": {"png": format!("https://img/{name}/{i}.png")},
    })
}

fn bolt(i: usize) -> Value {
    let mut bolt = card("Lightning Bolt", i);
    bolt["oracle_id"] = "bolt".into();
    bolt
}

fn delver() -> Value {
    let mut delver = card("Delver of Secrets // Insectile Aberration", 1);
    delver.as_object_mut().unwrap().remove("image_uris");
    delver["card_faces"] = json!([
        {"artist": "Front Artist", "image_uris": {"png": "https://img/front.png"}},
        {"artist": "Back Artist", "image_uris": {"png": "https://img/back.png"}},
    ]);
    delver
}

fn request(query: &str, set: Option<&str>, choose_print: bool) -> Request {
    Request {
        query: query.into(),
        set: set.map(str::to_string),
        choose_print,
    }
}

async fn menu(api: &Api, request: Request) -> Session {
    match Session::start(api, request).await {
        Start::Menu(session) => session,
        Start::Post(card) => panic!("posted {} right away", card.name),
    }
}

async fn posted(api: &Api, request: Request) -> Card {
    match Session::start(api, request).await {
        Start::Post(card) => *card,
        Start::Menu(session) => panic!("opened a menu: {}", shown(&session)),
    }
}

/// The rendered menu as JSON text.
fn shown(session: &Session) -> String {
    let (embed, rows) = session.render(|action| format!("id:{action}"));
    json!([session.notice(), embed, rows]).to_string()
}

fn pick(id: &str) -> Action {
    Action::Pick(id.into())
}

#[tokio::test]
async fn one_match_posts_right_away() {
    let (api, _) = fake_scryfall().await;
    let bolt = posted(&api, request(" lightning bolt ", None, false)).await;
    assert_eq!(bolt.id, "Lightning Bolt-0");
    assert_eq!(
        posted(&api, request("one dragon", None, false)).await.name,
        "Dragon 7"
    );
    // A set can be a code or a full name.
    for set in ["M10", "magic 2010"] {
        let bolt = posted(&api, request("Lightning Bolt", Some(set), false)).await;
        assert_eq!(bolt.id, "Lightning Bolt-3");
    }
    // Nothing to choose from: one print.
    let bolt = posted(&api, request("Lightning Bolt", Some("m10"), true)).await;
    assert_eq!(bolt.id, "Lightning Bolt-3");
}

#[tokio::test]
async fn paging_through_a_search() {
    let (api, log) = fake_scryfall().await;
    let mut s = menu(&api, request("t:dragon", None, false)).await;
    let first = shown(&s);
    assert!(first.contains("1-10 of 60 cards"), "{first}");
    assert!(first.contains("Dragon 9-9") && !first.contains("Dragon 10-10"));

    // Scryfall's second page is only fetched once the menu needs it.
    s.step(&api, Action::Next).await;
    assert_eq!(log.lock().unwrap().len(), 2);
    s.step(&api, Action::Next).await;
    assert_eq!(log.lock().unwrap().last().unwrap(), "search t:dragon p2");
    assert!(shown(&s).contains("21-30 of 60 cards"));

    for _ in 0..10 {
        s.step(&api, Action::Next).await;
    }
    assert!(shown(&s).contains("51-60 of 60 cards"));
    for _ in 0..10 {
        s.step(&api, Action::Previous).await;
    }
    assert_eq!(shown(&s), first);
}

#[tokio::test]
async fn picking_previews_before_posting() {
    let (api, _) = fake_scryfall().await;
    let mut s = menu(&api, request("t:dragon", None, false)).await;
    // Post means nothing until a card is picked.
    assert!(matches!(s.step(&api, Action::Post).await, Step::Show));
    assert!(matches!(s.step(&api, pick("Dragon 1-1")).await, Step::Show));
    assert!(shown(&s).contains("https://img/Dragon 1/1.png"));

    s.step(&api, Action::ChangePrint).await;
    assert_eq!(s.notice(), "That card only has this one print.");
    s.step(&api, Action::Back).await;
    assert_eq!(s.notice(), "");
    assert!(shown(&s).contains("1-10 of 60 cards"));

    s.step(&api, pick("Dragon 2-2")).await;
    match s.step(&api, Action::Post).await {
        Step::Post(card, 0) => assert_eq!(card.name, "Dragon 2"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(s.step(&api, Action::Cancel).await, Step::Cancel));
}

#[tokio::test]
async fn choosing_a_print() {
    let (api, _) = fake_scryfall().await;
    let mut s = menu(&api, request("Lightning Bolt", None, true)).await;
    assert!(shown(&s).contains("1-10 of 13 prints"));
    assert!(!shown(&s).contains("id:back"));
    s.step(&api, Action::Next).await;
    s.step(&api, pick("Lightning Bolt-12")).await;
    assert!(shown(&s).contains("id:post") && !shown(&s).contains("id:back"));
    // Change print returns to the same page of the list.
    s.step(&api, Action::ChangePrint).await;
    assert!(shown(&s).contains("11-13 of 13 prints"));
}

#[tokio::test]
async fn set_applies_to_the_search_it_was_given_with() {
    let (api, log) = fake_scryfall().await;
    let mut s = menu(&api, request("t:dragon", Some("m10"), true)).await;
    assert!(shown(&s).contains("`t:dragon` in M10"));
    s.step(
        &api,
        Action::Refine {
            query: "foo:bar".into(),
            set: None,
        },
    )
    .await;
    s.step(&api, pick("Dragon 1-1")).await;
    assert_eq!(
        log.lock().unwrap().last().unwrap(),
        "search oracleid:Dragon 1 set:m10 p1"
    );
}

#[tokio::test]
async fn refining() {
    let (api, _) = fake_scryfall().await;
    let refine = |query: &str| Action::Refine {
        query: query.into(),
        set: Some(" ".into()),
    };
    let mut s = menu(&api, request("t:dragon", None, false)).await;

    // A search Scryfall can't read keeps the old results, but the form keeps the new text.
    s.step(&api, refine("foo:bar")).await;
    assert!(s.notice().contains("Unknown keyword"), "{}", s.notice());
    assert!(shown(&s).contains("of 60 cards"));
    assert_eq!(s.request().query, "foo:bar");

    // One match is a preview here, not a post.
    s.step(&api, refine("Lightning Bolt")).await;
    assert!(shown(&s).contains("id:post"));
    s.step(&api, Action::ChangePrint).await;
    assert!(shown(&s).contains("of 13 prints"));
    s.step(&api, Action::Back).await;
    s.step(&api, Action::Back).await;
    assert!(shown(&s).contains("of 60 cards"));
}

#[tokio::test]
async fn nothing_found_offers_a_close_name() {
    let (api, _) = fake_scryfall().await;
    let mut s = menu(&api, request("lightnig bolt", None, false)).await;
    assert!(shown(&s).contains("No cards match `lightnig bolt`."));
    assert!(shown(&s).contains("Use Lightning Bolt"));
    s.step(&api, Action::Suggestion).await;
    assert!(shown(&s).contains("id:post"));

    let s = menu(&api, request("Lightning Bolt", Some("lea"), false)).await;
    assert!(shown(&s).contains("No cards match `Lightning Bolt` in LEA."));
    assert!(shown(&s).contains("Use Lightning Bolt"));

    let s = menu(&api, request("t:nothing", None, false)).await;
    assert!(!shown(&s).contains("id:suggestion") && shown(&s).contains("id:refine"));

    let s = menu(&api, request("Lightning Bolt", Some("nope"), false)).await;
    assert!(shown(&s).contains("I don't know a set called"));
}

#[tokio::test]
async fn backs_off_after_a_429() {
    let (api, log) = fake_scryfall().await;
    let mut s = menu(&api, request("slow down", None, false)).await;
    assert!(shown(&s).contains("too many requests"));
    let before = log.lock().unwrap().len();
    let query = "t:dragon".into();
    s.step(&api, Action::Refine { query, set: None }).await;
    assert!(s.notice().contains("too many requests"));
    assert_eq!(
        log.lock().unwrap().len(),
        before,
        "no request while locked out"
    );
}

#[tokio::test]
async fn two_sided_cards_flip() {
    let (api, _) = fake_scryfall().await;
    let card = posted(&api, request("Delver of Secrets", None, false)).await;
    assert_eq!(card.sides(), 2);
    assert_eq!(
        card.side(1),
        (Some("https://img/back.png"), Some("Back Artist"))
    );

    let mut s = menu(&api, request("t:dragon", None, false)).await;
    let query = "Delver of Secrets".into();
    s.step(&api, Action::Refine { query, set: None }).await;
    assert!(shown(&s).contains("front.png"));
    s.step(&api, Action::Flip).await;
    assert!(shown(&s).contains("back.png"));
    assert!(matches!(s.step(&api, Action::Post).await, Step::Post(_, 1)));
    s.step(&api, Action::Flip).await;
    assert!(shown(&s).contains("front.png"));
}

/// Every view stays inside Discord's limits, even with the longest names there are.
#[test]
fn menus_fit_discords_limits() {
    let mut long = card(&"_".repeat(150), 1);
    long["type_line"] = "Legendary ".repeat(30).into();
    long["set_name"] = "Set ".repeat(40).into();
    long["artist"] = "Artist ".repeat(30).into();
    long["scryfall_uri"] = format!("https://scryfall.com/{}", "x".repeat(200)).into();
    let long: Card = serde_json::from_value(long).unwrap();
    let list = || Listing {
        query: String::new(),
        prints: false,
        total: 60,
        cards: vec![long.clone(); 60],
        api_pages: 1,
        has_more: false,
    };
    let boxed = || Box::new(long.clone());
    let long_request = request(&"q".repeat(300), None, false);
    let views = [
        View::Empty {
            text: "x".into(),
            suggestion: Some(boxed()),
        },
        View::Cards {
            request: long_request,
            list: list(),
            page: 0,
        },
        View::Prints {
            card: boxed(),
            list: list(),
            page: 0,
        },
        View::Preview {
            card: boxed(),
            side: 0,
        },
    ];
    for view in views {
        let mut session = Session {
            request: Request::default(),
            views: Vec::new(),
            notice: None,
        };
        session.views.push(View::Empty {
            text: "below".into(),
            suggestion: None,
        });
        session.views.push(view);
        let (embed, rows) = session.render(|a| a.to_string());
        let (embed, rows) = (json!(embed), json!(rows));
        let len = |v: &Value| v.as_str().unwrap_or_default().chars().count();
        assert!(len(&embed["title"]) <= 256);
        assert!(len(&embed["description"]) <= 4096);
        assert!(len(&embed["footer"]["text"]) <= 2048);
        for row in rows.as_array().unwrap() {
            let components = row["components"].as_array().unwrap();
            assert!((1..=5).contains(&components.len()));
            for c in components {
                assert!(len(&c["label"]) <= 80);
                for option in c["options"].as_array().into_iter().flatten() {
                    assert!((1..=100).contains(&len(&option["label"])));
                    assert!(len(&option["description"]) <= 100);
                }
            }
        }
    }
}
