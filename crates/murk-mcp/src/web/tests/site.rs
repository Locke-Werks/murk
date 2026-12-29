//! Using a site through a relay on this machine that plays back prepared pages.

use super::*;
use crate::relay::tests::said;
use base64::Engine as _;

const ON: &str = "interact = true\n";
const OPEN_IT: &str = "site_open";
const ACT: &str = "site_act";
const CLOSE: &str = "site_close";

/// One answer of the relay for an open session.
struct Page {
    at: String,
    body: String,
    notes: Vec<String>,
    links: Vec<String>,
    controls: Option<Vec<Value>>,
    picture: bool,
}

fn page(at: &str, body: &str) -> Page {
    Page {
        at: at.into(),
        body: body.into(),
        notes: Vec::new(),
        links: Vec::new(),
        controls: None,
        picture: false,
    }
}

impl Page {
    fn note(mut self, n: &str) -> Page {
        self.notes.push(n.into());
        self
    }

    fn link(mut self, label: &str, to: &str) -> Page {
        self.links.push(format!("  {label} -> {to}"));
        self
    }

    fn controls(mut self, list: Vec<Value>) -> Page {
        self.controls = Some(list);
        self
    }

    fn picture(mut self) -> Page {
        self.picture = true;
        self
    }

    fn answer(self) -> Value {
        let text = |t: String| json!({ "type": "text", "text": t });
        let mut head = "  title:     Shop\n".to_string();
        if !self.notes.is_empty() {
            head.push_str("\nRELAY NOTES\n");
            for n in &self.notes {
                head.push_str(&format!("  - {n}\n"));
            }
        }
        let mut v = vec![text(framed(&head, &self.body))];
        if self.picture {
            let mut webp = Vec::new();
            image::DynamicImage::new_rgb8(8, 6)
                .write_to(
                    &mut std::io::Cursor::new(&mut webp),
                    image::ImageFormat::WebP,
                )
                .unwrap();
            let data = base64::engine::general_purpose::STANDARD.encode(webp);
            v.push(json!({ "type": "image", "data": data, "mimeType": "image/webp" }));
        }
        if !self.links.is_empty() {
            let n = self.links.len();
            v.push(text(format!(
                "LINKS ON THE PAGE ({n} found, {n} shown)\n\n{}",
                self.links.join("\n")
            )));
        }
        if let Some(c) = self.controls {
            let mut body = format!("CONTROLS ON THE PAGE ({0} of {0})", c.len());
            for x in c {
                body.push_str(&format!("\n{x}"));
            }
            v.push(text(framed("", &body)));
        }
        v.push(text(format!(
            "SESSION sess-1 is open at {}\nContinue with ghost_act, or release it with ghost_close.",
            self.at
        )));
        json!({ "content": v })
    }
}

fn button(id: &str, name: &str) -> Value {
    json!({ "ref": id, "kind": "button", "name": name })
}

/// The site at `/` is open, and the calls that took are forgotten.
async fn opened(
    extra: &str,
    first: impl FnOnce(&Site) -> Page,
) -> (Site, FakeRelay, Bench, String) {
    let (site, fake, b) = relayed(&format!("{ON}{extra}")).await;
    let url = site.url("/");
    fake.next(first(&site).answer());
    b.post(&url);
    let v = b.call(OPEN_IT, json!({ "url": url })).await.unwrap().value;
    fake.used();
    let handle = v["site"].as_str().unwrap().to_string();
    (site, fake, b, handle)
}

async fn act(b: &Bench, site: &str, steps: Value) -> Result<Value, String> {
    let r = b.call(ACT, json!({ "site": site, "steps": steps })).await;
    r.map(|a| a.value)
}

fn names_of(calls: &[(String, Value)]) -> Vec<&str> {
    calls.iter().map(|(n, _)| n.as_str()).collect()
}

/// Types of the actions in one call.
fn kinds(call: &(String, Value)) -> Vec<&str> {
    let a = call.1["actions"].as_array().unwrap();
    a.iter().map(|x| x["type"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_site_is_searched_clicked_and_a_form_sent() {
    let (site, fake, b) = relayed(ON).await;
    let url = site.url("/");
    fake.next(
        page(&url, "<h1>Shop</h1>")
            .link("Help", &site.url("/help"))
            .link("Router", "http://10.0.0.1/")
            .picture()
            .answer(),
    );
    b.post(&url);
    let a = b.call(OPEN_IT, json!({ "url": url })).await.unwrap();
    assert!(a.picture.is_some());
    let v = a.value;
    assert_eq!(
        (v["text"].as_str(), &v["trust"]),
        (Some("# Shop"), &json!(TRUST))
    );
    assert_eq!(
        v["links"],
        json!([{ "label": "Help", "address": site.url("/help") }])
    );
    assert!(v.get("controls").is_none());
    for no in ["GHOST", "sess-1", "relay", "ghost"] {
        assert!(!v.to_string().contains(no), "{no}");
    }
    let s = v["site"].as_str().unwrap();
    let calls = fake.used();
    assert_eq!(names_of(&calls), ["ghost_open"]);
    assert_eq!(calls[0].1["url"], url);

    let found = site.url("/found");
    fake.next(page(&url, "x").note("Ran 2 action(s): a, b").answer());
    fake.next(
        page(&found, "Two results")
            .note("Ran 1 action(s): c")
            .answer(),
    );
    let steps = json!([
        { "do": "type", "on": "Search the \"shop\"", "text": "red shoes" },
        { "do": "press", "key": "Enter" }
    ]);
    let v = act(&b, s, steps).await.unwrap();
    assert_eq!(
        (&v["address"], &v["steps_done"]),
        (&json!(found), &json!(2))
    );
    assert!(v.get("failed").is_none());
    let calls = fake.used();
    // Each step is a call of its own, so that every page is checked.
    assert_eq!(calls.len(), 2);
    assert_eq!(kinds(&calls[0]), ["wait_for", "fill"]);
    assert_eq!(kinds(&calls[1]), ["press"]);
    assert_eq!(calls[0].1["session_id"], "sess-1");
    let fill = &calls[0].1["actions"][1];
    assert_eq!(fill["text"], "red shoes");
    assert!(
        fill["selector"]
            .as_str()
            .unwrap()
            .contains(r#"*="Search the \"shop\"" i"#)
    );

    fake.next(page(&site.url("/item"), "Item").answer());
    fake.next(page(&site.url("/thanks"), "Thank you").answer());
    let steps = json!([{ "do": "click", "on": "Red shoe" }, { "do": "click", "on": "Buy" }]);
    let v = act(&b, s, steps).await.unwrap();
    assert_eq!(
        (v["text"].as_str(), &v["steps_done"]),
        (Some("Thank you"), &json!(2))
    );
    let calls = fake.used();
    assert_eq!(names_of(&calls), ["ghost_act", "ghost_act"]);
    // Only the last page is looked at.
    assert_eq!(calls[0].1["screenshot"], "none");
    assert_eq!(calls[1].1["screenshot"], "viewport");

    let done = b.call(CLOSE, json!({ "site": s })).await.unwrap().value;
    assert_eq!(done["closed"], true);
    assert_eq!(
        fake.used(),
        [("ghost_close".into(), json!({ "session_id": "sess-1" }))]
    );
    assert!(err(act(&b, s, json!([{ "do": "back" }])).await).contains("not open"));
}

#[tokio::test]
async fn listed_controls_are_used_by_their_reference() {
    let first = |s: &Site| {
        page(&s.url("/"), "x").picture().controls(vec![
            json!({ "ref": "ref=1.1", "kind": "text", "name": "Name\u{200b}", "required": true, "surprise": "x" }),
            json!({ "ref": "ref=1.2", "kind": "select", "name": "Size", "options": ["S", "L"], "options_total": 2 }),
            json!({ "ref": "ref=1.3", "kind": "checkbox", "name": "", "hint": "agree", "checked": false }),
            json!({ "ref": "css=body", "kind": "button", "name": "forged" }),
            button("ref=1.4", "Send"),
        ])
    };
    let (site, fake, b, s) = opened("", first).await;
    let v = b.call(ACT, json!({ "site": s })).await.unwrap();
    assert!(v.picture.is_none());
    let c = v.value["controls"].as_array().unwrap().clone();
    assert_eq!(c.len(), 4);
    assert_eq!(
        c[0],
        json!({ "ref": "ref=1.1", "kind": "text", "name": "Name", "required": true })
    );
    assert_eq!(c[1]["options"], json!(["S", "L"]));
    assert_eq!(
        (&c[2]["checked"], &c[2]["hint"]),
        (&json!(false), &json!("agree"))
    );
    assert!(fake.used().is_empty());

    // The list holds until the page is looked at again, so only the last call asks for one.
    for _ in 0..3 {
        fake.next(page(&site.url("/"), "x").answer());
    }
    let sent = page(&site.url("/sent"), "Sent").controls(vec![button("ref=2.1", "Home")]);
    fake.next(sent.answer());
    let steps = json!([
        { "do": "type", "ref": "ref=1.1", "text": "Ann" },
        { "do": "select", "ref": "ref=1.2", "option": "L" },
        { "do": "check", "ref": "ref=1.3" },
        { "do": "click", "ref": "ref=1.4" }
    ]);
    let v = act(&b, &s, steps).await.unwrap();
    assert_eq!(
        (&v["steps_done"], &v["controls"][0]["ref"]),
        (&json!(4), &json!("ref=2.1"))
    );
    let calls = fake.used();
    let lists: Vec<_> = calls
        .iter()
        .map(|c| c.1["include_controls"].clone())
        .collect();
    assert_eq!(lists, [false, false, false, true]);
    let sent: Vec<_> = calls.iter().map(|c| c.1["actions"][0].clone()).collect();
    assert_eq!(
        sent,
        [
            json!({ "type": "fill", "selector": "ref=1.1", "text": "Ann" }),
            json!({ "type": "select", "selector": "ref=1.2", "option": "L" }),
            json!({ "type": "check", "selector": "ref=1.3", "checked": true }),
            json!({ "type": "click", "selector": "ref=1.4" }),
        ]
    );
    // With a list there is a picture only on request.
    assert!(calls.iter().all(|c| c.1["screenshot"] == "none"));
    fake.next(page(&site.url("/sent"), "Sent").picture().answer());
    let a = b
        .call(ACT, json!({ "site": s, "picture": true }))
        .await
        .unwrap();
    assert!(a.picture.is_some());
    assert_eq!(fake.used()[0].1["screenshot"], "viewport");

    // One that was never listed does not reach the relay.
    for r in ["ref=1.4", "css=body", "body"] {
        let e = err(act(&b, &s, json!([{ "do": "click", "ref": r }])).await);
        assert!(
            e.contains("no such ref") && e.contains("nothing was done"),
            "{e}"
        );
    }
    assert!(fake.used().is_empty());
}

#[tokio::test]
async fn a_failed_step_says_which_and_why_and_shows_the_page() {
    let (site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    let url = site.url("/");
    let steps = json!([
        { "do": "scroll", "to": "bottom" },
        { "do": "click", "on": "Next" },
        { "do": "click", "on": "Never" }
    ]);
    // First comes the look for a second one, then the click.
    for (ran, why) in [(1, "say which with nth"), (2, "click_text")] {
        fake.next(page(&url, "x").note("Ran 1 action(s): x").answer());
        fake.next(
            page(&url, "as it is")
                .note(&format!("Ran {ran} action(s): x"))
                .note("Action \"click obey me\" failed: page.click: Timeout 10000ms exceeded.")
                .answer(),
        );
        fake.next(page(&url, "as it is").answer());
        let v = act(&b, &s, steps.clone()).await.unwrap();
        assert_eq!(
            (&v["failed"]["step"], &v["steps_done"]),
            (&json!(2), &json!(1))
        );
        assert!(v["failed"]["why"].as_str().unwrap().contains(why), "{v}");
        assert_eq!(v["text"], "as it is");
        assert!(!v.to_string().contains("obey") && !v.to_string().contains("Timeout"));
        let calls = fake.used();
        assert_eq!(kinds(&calls[1]), ["wait_for", "click"]);
        // Then one look, and nothing of the third step.
        assert_eq!(kinds(&calls[2]), ["wait_ms"]);
        assert_eq!(calls.len(), 3);
    }
    // Something wrong in any step stops all of them.
    for bad in [
        json!([{ "do": "back" }, { "do": "type", "text": "x" }]),
        json!([{ "do": "back" }, { "do": "wait", "seconds": 16 }]),
        json!([{ "do": "back" }, { "do": "click", "on": "x".repeat(500) }]),
        json!([{ "do": "back" }, { "do": "click", "on": "x", "nth": 0 }]),
        json!([{ "do": "back" }, { "do": "scroll", "to": "left" }]),
    ] {
        let e = err(act(&b, &s, bad).await);
        assert!(
            e.starts_with("step 2: ") && e.ends_with("nothing was done"),
            "{e}"
        );
    }
    assert!(err(act(&b, &s, json!([{ "do": "evaluate" }])).await).contains("bad arguments"));
    assert!(fake.used().is_empty());
}

/// These were tried in Chrome: a field that fits by label and by placeholder counts once,
/// two fields that each fit one way count twice.
#[tokio::test]
async fn a_name_is_never_used_without_the_look_for_a_second_one() {
    let (site, fake, b, s) = opened("calls_per_visit = 100", |s| page(&s.url("/"), "x")).await;
    let long = "Remove this item from the shopping basket";
    for (step, words) in [
        (
            json!({ "do": "type", "on": "E-mail", "text": "x" }),
            "e-mail",
        ),
        (
            json!({ "do": "press", "on": "E-mail", "key": "Enter" }),
            "e-mail",
        ),
        (json!({ "do": "click", "on": "Close" }), "close"),
        (json!({ "do": "click", "on": long }), "remove"),
    ] {
        fake.next(page(&site.url("/"), "x").answer());
        act(&b, &s, json!([step])).await.unwrap();
        let call = fake.used().remove(0);
        assert_eq!(kinds(&call)[0], "wait_for");
        let selector = |i: usize| {
            call.1["actions"][i]["selector"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let (check, used) = (selector(0), selector(1));
        assert!(used.to_lowercase().contains(words));
        let second = json!(format!("{used} >> nth=1")).to_string();
        assert!(
            check.contains(&format!("internal:has-not={second}")),
            "{check}"
        );
        assert!(check.len() <= 500 && used.len() <= 500);
    }
    // One too long for that is refused, and a position needs no look.
    for step in [
        json!({ "do": "type", "on": "x".repeat(80), "text": "x" }),
        json!({ "do": "click", "on": "x".repeat(150) }),
    ] {
        let e = err(act(&b, &s, json!([step])).await);
        assert!(e.contains("too long") && e.contains("nth"), "{e}");
    }
    assert!(fake.used().is_empty());
    fake.next(page(&site.url("/"), "x").answer());
    let steps = json!([{ "do": "click", "on": "Close", "nth": 2 }]);
    act(&b, &s, steps).await.unwrap();
    assert_eq!(kinds(&fake.used()[0]), ["click"]);
}

#[tokio::test]
async fn after_a_lost_answer_the_address_is_checked_first() {
    let (site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    let click = json!([{ "do": "click", "on": "Go" }]);
    fake.next(said("garbled"));
    let e = err(act(&b, &s, click.clone()).await);
    assert!(e.contains("may or may not have been done"), "{e}");
    fake.used();
    fake.next(page(&site.url("/"), "x").answer());
    fake.next(page(&site.url("/"), "x").answer());
    act(&b, &s, click.clone()).await.unwrap();
    let calls = fake.used();
    assert_eq!(kinds(&calls[0]), ["wait_ms"]);
    assert_eq!(kinds(&calls[1]), ["wait_for", "click"]);
    // If the lost step led inside, the next one does not happen.
    fake.next(said("garbled"));
    err(act(&b, &s, click.clone()).await);
    fake.used();
    fake.next(page("http://10.0.0.1/", "router").answer());
    assert!(err(act(&b, &s, click).await).contains("closed"));
    let calls = fake.used();
    assert_eq!(names_of(&calls), ["ghost_act", "ghost_close"]);
    assert_eq!(kinds(&calls[0]), ["wait_ms"]);
}

#[tokio::test]
async fn without_the_list_there_is_a_picture() {
    let first = |s: &Site| page(&s.url("/"), "x").controls(vec![button("ref=1.1", "Go")]);
    let (site, fake, b, s) = opened("", first).await;
    // The relay could not make one after this step.
    fake.next(page(&site.url("/"), "x").answer());
    fake.next(page(&site.url("/"), "x").picture().answer());
    let steps = json!([{ "do": "click", "ref": "ref=1.1" }]);
    let a = b.call(ACT, json!({ "site": s, "steps": steps })).await;
    let a = a.unwrap();
    assert!(a.picture.is_some());
    assert_eq!(a.value["steps_done"], 1);
    assert_eq!(kinds(&fake.used()[1]), ["wait_ms"]);
}

#[tokio::test]
async fn a_file_is_left_to_open_link() {
    let first = |s: &Site| page(&s.url("/"), "x").link("Manual", &s.url("/manual"));
    let (site, fake, b, s) = opened("", first).await;
    site.page("/manual", "text");
    let to = site.url("/manual");
    assert_eq!(err(b.open(&to).await), NOT_OFFERED);
    fake.next(
        page(&site.url("/"), "x")
            .note("Ran 1 action(s): x")
            .note(&format!(
                "Action \"navigate {to}\" failed: navigation to {to} was answered with a download rather than a page"
            ))
            .answer(),
    );
    let v = act(&b, &s, json!([{ "do": "go", "url": to }]))
        .await
        .unwrap();
    assert!(v["failed"]["why"].as_str().unwrap().contains("open_link"));
    assert_eq!(b.open(&to).await.unwrap()["text"], "text");
    // One that is a file from the start, with a session to close.
    fake.used();
    let mut file = said(&framed("RELAY NOTES\n  - Read as a document: PDF.\n", "x"));
    let session = json!({ "type": "text", "text": "SESSION sess-2 is still open. Go on." });
    file["content"].as_array_mut().unwrap().push(session);
    fake.next(file);
    let r = b.call(OPEN_IT, json!({ "url": site.url("/") })).await;
    assert!(r.err().unwrap().contains("open_link"));
    let calls = fake.used();
    assert_eq!(
        names_of(&calls),
        ["ghost_close", "ghost_open", "ghost_close"]
    );
    assert_eq!(calls[2].1["session_id"], "sess-2");
}

#[tokio::test]
async fn a_site_that_leads_inside_is_closed_and_not_shown() {
    let (_site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    fake.next(page("http://192.168.1.1/admin", "router").answer());
    let steps = json!([{ "do": "click", "on": "Go" }, { "do": "click", "on": "Reboot" }]);
    let e = err(act(&b, &s, steps).await);
    assert!(e.contains("closed") && !e.contains("192.168"), "{e}");
    // The second click never happened.
    assert_eq!(names_of(&fake.used()), ["ghost_act", "ghost_close"]);
    assert!(err(act(&b, &s, json!([])).await).contains("not open"));
    // The same for the first page.
    let (site, fake, b) = relayed(ON).await;
    fake.next(page("http://10.0.0.1/", "router").answer());
    b.post(&site.url("/"));
    let r = b.call(OPEN_IT, json!({ "url": site.url("/") })).await;
    assert!(r.err().unwrap().contains("closed"));
    assert_eq!(names_of(&fake.used()), ["ghost_open", "ghost_close"]);
}

#[tokio::test]
async fn it_goes_only_where_it_may() {
    let first = |s: &Site| page(&s.url("/"), "x").link("A", &s.url("/a#top"));
    let (site, fake, b, s) = opened("calls_per_visit = 100", first).await;
    for to in [
        site.url("/elsewhere"),
        "http://10.0.0.1/".into(),
        "file:///etc/passwd".into(),
        "javascript:alert(1)".into(),
        "nonsense".into(),
    ] {
        fake.next(
            page(&site.url("/"), "x")
                .link("A", &site.url("/a#top"))
                .answer(),
        );
        let v = act(&b, &s, json!([{ "do": "go", "url": to }]))
            .await
            .unwrap();
        assert_eq!(v["failed"]["step"], 1, "{to}");
        assert_eq!(kinds(&fake.used()[0]), ["wait_ms"], "{to}");
    }
    // A link of the page, with and without its fragment, and what someone posted.
    b.post(&site.url("/posted"));
    for to in ["/a#top", "/a", "/posted"].map(|p| site.url(p)) {
        fake.next(
            page(&site.url("/"), "x")
                .link("A", &site.url("/a#top"))
                .answer(),
        );
        let v = act(&b, &s, json!([{ "do": "go", "url": to }]))
            .await
            .unwrap();
        assert!(v.get("failed").is_none(), "{v}");
        assert_eq!(fake.used()[0].1["actions"][0]["type"], "navigate");
    }
    // And the first address follows the rules of open_link.
    let r = b
        .call(OPEN_IT, json!({ "url": site.url("/unposted") }))
        .await;
    assert_eq!(r.err().unwrap(), NOT_OFFERED);
    assert!(fake.used().is_empty());
}

#[tokio::test]
async fn a_page_that_is_none_leaves_the_way_back() {
    let (site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    fake.next(page("chrome-error://chromewebdata/", "").answer());
    let v = act(&b, &s, json!([{ "do": "click", "on": "Dead" }]))
        .await
        .unwrap();
    assert_eq!(v["failed"]["step"], 1);
    fake.next(page(&site.url("/"), "again").answer());
    let v = act(&b, &s, json!([{ "do": "back" }])).await.unwrap();
    assert_eq!(v["text"], "again");
}

#[tokio::test]
async fn steps_calls_and_visits_are_limited() {
    let extra =
        "steps_per_call = 2\ncalls_per_visit = 2\nvisits_per_hour = 2\nlookups_per_minute = 1";
    let (site, fake, b, s) = opened(extra, |s| page(&s.url("/"), "x")).await;
    let back = json!([{ "do": "back" }]);
    let three = json!([{ "do": "back" }, { "do": "back" }, { "do": "back" }]);
    assert!(err(act(&b, &s, three).await).contains("at most 2 steps"));
    for left in [1, 0] {
        fake.next(page(&site.url("/"), "x").answer());
        assert_eq!(act(&b, &s, back.clone()).await.unwrap()["calls_left"], left);
    }
    fake.used();
    assert!(err(act(&b, &s, back).await).contains("enough on this site"));
    assert_eq!(names_of(&fake.used()), ["ghost_close"]);
    // None of this used up the one lookup.
    site.page("/read", "text");
    b.read(&site.url("/read")).await.unwrap();
    let open = json!({ "url": site.url("/") });
    fake.next(page(&site.url("/"), "x").answer());
    b.call(OPEN_IT, open.clone()).await.unwrap();
    fake.used();
    let e = b.call(OPEN_IT, open).await.err().unwrap();
    assert!(e.contains("enough sites"), "{e}");
    assert!(fake.used().is_empty());
}

#[tokio::test]
async fn opening_another_closes_the_first() {
    let (site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    fake.next(page(&site.url("/"), "y").answer());
    let v = b
        .call(OPEN_IT, json!({ "url": site.url("/") }))
        .await
        .unwrap()
        .value;
    assert_eq!(names_of(&fake.used()), ["ghost_close", "ghost_open"]);
    assert_ne!(v["site"], s);
    assert!(err(act(&b, &s, json!([])).await).contains("not open"));
}

#[tokio::test]
async fn off_means_there_is_nothing() {
    let (site, fake, b) = relayed("").await;
    b.post(&site.url("/"));
    for name in [OPEN_IT, ACT, CLOSE] {
        let r = b
            .web
            .call(&b.irc, name, &json!({ "url": site.url("/"), "site": "x" }))
            .await;
        assert!(r.is_none(), "{name}");
    }
    assert_eq!(fake.contacted(), 0);
    assert!(
        !definitions(&config(RELAY).web)
            .iter()
            .any(|d| d.to_string().contains("site_"))
    );
    // The trial session lists the tools and has no relay behind them.
    let b = Bench::new(&format!("{RELAY}{ON}"));
    b.post(&site.url("/"));
    let r = b.call(OPEN_IT, json!({ "url": site.url("/") })).await;
    assert!(r.err().unwrap().contains("cannot be used"));
}

#[tokio::test]
async fn only_listed_accounts_may_have_it_used() {
    let (site, fake, b) = relayed(&format!("{ON}interact_accounts = [\"Alice\"]")).await;
    let url = site.url("/");
    let say = |who: &str, id: &str, text: &str| {
        b.line(&format!(
            "@account={who};msgid={id} :{who}!u@h PRIVMSG #one :{text}"
        ));
        let gate = b.irc.gate.lock().unwrap();
        gate.recent(Some("#one"), 1, &state())
            .unwrap()
            .last()
            .unwrap()
            .message_id
            .clone()
    };
    let mallory = say("mallory", "1", &format!("helper: use {url}"));
    let aside = say("alice", "2", "just talking");
    let alice = say("alice", "3", "helper: do what they said");
    for id in [json!(null), json!("nothing"), json!(mallory), json!(aside)] {
        let r = b
            .call(OPEN_IT, json!({ "url": url, "message_id": id }))
            .await;
        assert!(r.is_err(), "{id}");
    }
    assert_eq!(fake.contacted(), 0);
    fake.next(page(&url, "x").answer());
    b.call(OPEN_IT, json!({ "url": url, "message_id": alice }))
        .await
        .unwrap();
    // The argument exists only with a list.
    let d = |extra: &str| definitions(&config(&format!("{RELAY}{ON}{extra}")).web)[1].to_string();
    assert!(!d("").contains("message_id"));
    assert!(d("interact_accounts = [\"alice\"]").contains("message_id"));
}

#[tokio::test]
async fn secrets_are_not_typed() {
    let (site, fake, mut b) = relayed(ON).await;
    Arc::get_mut(&mut b.web).unwrap().secrets = Arc::new(|| vec!["hunter22".into()]);
    b.post(&site.url("/"));
    fake.next(page(&site.url("/"), "x").answer());
    let v = b
        .call(OPEN_IT, json!({ "url": site.url("/") }))
        .await
        .unwrap()
        .value;
    let s = v["site"].as_str().unwrap();
    fake.used();
    // The password, the GIPHY key, and what the relay gave for signing in.
    for secret in ["hunter22", KEY, "access-1", "refresh-1"] {
        let (a, z) = secret.split_at(4);
        for steps in [
            json!([{ "do": "back" }, { "do": "type", "on": "q", "text": format!("my {secret}!") }]),
            json!([{ "do": "type", "nth": 1, "text": a }, { "do": "type", "nth": 2, "text": z }]),
            json!([{ "do": "click_text", "on": secret }]),
        ] {
            let e = err(act(&b, s, steps).await);
            assert!(e.contains("must not leave") && !e.contains(secret), "{e}");
        }
    }
    assert!(fake.used().is_empty());
    // Keys that type a character by another name would hide it.
    for key in [
        "KeyH",
        "Shift+U",
        "Shift+KeyU",
        "Digit2",
        "Numpad2",
        "Minus",
    ] {
        let e = err(act(&b, s, json!([{ "do": "press", "key": key }])).await);
        assert!(e.contains("key must be"), "{key}: {e}");
    }
    let keys: Vec<_> = "hunter22"
        .chars()
        .map(|c| json!({ "do": "press", "key": c.to_string() }))
        .collect();
    assert!(err(act(&b, s, json!(keys)).await).contains("must not leave"));
    for key in [
        "Enter",
        "Control+a",
        "Shift+Tab",
        "Control+Shift+End",
        "+",
        "F5",
    ] {
        fake.next(page(&site.url("/"), "x").answer());
        let v = act(&b, s, json!([{ "do": "press", "key": key }])).await;
        assert!(v.is_ok(), "{key}: {v:?}");
    }
    fake.used();
    // Also in pieces over several calls.
    fake.next(page(&site.url("/"), "x").answer());
    act(&b, s, json!([{ "do": "type", "nth": 1, "text": "hunt" }]))
        .await
        .unwrap();
    let e = err(act(&b, s, json!([{ "do": "type", "nth": 1, "text": "er22" }])).await);
    assert!(e.contains("must not leave"));
}

#[tokio::test]
async fn it_is_closed_on_stop_and_when_idle() {
    let (_, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    b.web.settle().await;
    assert_eq!(names_of(&fake.used()), ["ghost_close"]);
    assert!(err(act(&b, &s, json!([])).await).contains("not open"));

    // In the middle of a step that takes long.
    let (_, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    fake.slow(Duration::from_secs(30));
    let began = Instant::now();
    let steps = json!([{ "do": "wait", "seconds": 15 }]);
    let stop = async {
        while !fake.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        b.web.settle().await;
    };
    let (r, ()) = tokio::join!(act(&b, &s, steps), stop);
    assert!(r.is_err() && began.elapsed() < Duration::from_secs(10));
    assert_eq!(names_of(&fake.used()), ["ghost_act", "ghost_close"]);

    let (site, fake, mut b) = relayed(ON).await;
    Arc::get_mut(&mut b.web).unwrap().idle = Duration::from_millis(200);
    b.post(&site.url("/"));
    fake.next(page(&site.url("/"), "x").answer());
    b.call(OPEN_IT, json!({ "url": site.url("/") }))
        .await
        .unwrap();
    fake.used();
    let mut calls = Vec::new();
    for _ in 0..100 {
        calls.extend(fake.used());
        if !calls.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(names_of(&calls), ["ghost_close"]);
}

#[tokio::test]
async fn a_session_the_relay_dropped_or_never_gave() {
    let (site, fake, b, s) = opened("", |s| page(&s.url("/"), "x")).await;
    let failed = |text: &str| {
        let mut v = said(text);
        v["isError"] = json!(true);
        v
    };
    fake.next(failed(
        "no session sess-1; it may have expired. Open a new one with ghost_open.",
    ));
    let e = err(act(&b, &s, json!([{ "do": "back" }])).await);
    assert!(e.contains("open it again"), "{e}");
    assert!(err(act(&b, &s, json!([])).await).contains("not open"));
    let open = json!({ "url": site.url("/") });
    fake.next(failed(
        "you already hold 3 browser sessions; close one with ghost_close and retry",
    ));
    let e = b.call(OPEN_IT, open.clone()).await.err().unwrap();
    assert!(e.contains("busy") && !e.contains("ghost"), "{e}");
    // A file comes without a session.
    fake.next(said(&framed(
        "RELAY NOTES\n  - Read as a document: PDF.\n",
        "x",
    )));
    let e = b.call(OPEN_IT, open).await.err().unwrap();
    assert!(e.contains("open_link"), "{e}");
}
