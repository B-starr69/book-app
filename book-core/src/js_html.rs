//! Native HTML parsing for source scripts, so they can use CSS selectors instead of regex.
//!
//! Scripts get a global `parseHtml(html)` that returns a document node. Every node has:
//!
//! - `select(css)` → array of matching descendant nodes
//! - `selectFirst(css)` → first match, or `null`
//! - `text()` → text content, whitespace collapsed and trimmed
//! - `ownText()` → only the node's direct text, not its children's
//! - `html()` / `outerHtml()` → inner / outer markup
//! - `attr(name)` → attribute value, or `""` when missing
//! - `hasAttr(name)`, `attrs()` → all attributes as an object
//! - `tag()`, `children()`, `parent()`
//!
//! Example:
//! ```js
//! var doc = parseHtml(html);
//! var title = doc.selectFirst("h1.novel-title").text();
//! var links = doc.select("ul.chapters a").map(function (a) { return a.attr("href"); });
//! ```
//!
//! Parsed documents live in a per-context store and go away with the script run.

use rquickjs::{Ctx, Function};
use ego_tree::NodeId;
use scraper::{ElementRef, Html, Node, Selector};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// JS side of the API: thin wrappers over the native `__html*` functions.
const PRELUDE: &str = r#"
(function () {
  function HtmlNode(doc, node) { this._d = doc; this._n = node; }
  function wrap(doc, ids) { return ids.map(function (n) { return new HtmlNode(doc, n); }); }
  HtmlNode.prototype.select = function (css) { return wrap(this._d, __htmlSelect(this._d, this._n, css)); };
  HtmlNode.prototype.selectFirst = function (css) {
    var ids = __htmlSelect(this._d, this._n, css, 1);
    return ids.length ? new HtmlNode(this._d, ids[0]) : null;
  };
  HtmlNode.prototype.text = function () { return __htmlText(this._d, this._n, false); };
  HtmlNode.prototype.ownText = function () { return __htmlText(this._d, this._n, true); };
  HtmlNode.prototype.html = function () { return __htmlMarkup(this._d, this._n, false); };
  HtmlNode.prototype.outerHtml = function () { return __htmlMarkup(this._d, this._n, true); };
  HtmlNode.prototype.attr = function (name) { return __htmlAttr(this._d, this._n, name); };
  HtmlNode.prototype.hasAttr = function (name) { return __htmlHasAttr(this._d, this._n, name); };
  HtmlNode.prototype.attrs = function () { return __htmlAttrs(this._d, this._n); };
  HtmlNode.prototype.tag = function () { return __htmlTag(this._d, this._n); };
  HtmlNode.prototype.children = function () { return wrap(this._d, __htmlChildren(this._d, this._n)); };
  HtmlNode.prototype.parent = function () {
    var p = __htmlParent(this._d, this._n);
    return p < 0 ? null : new HtmlNode(this._d, p);
  };
  globalThis.parseHtml = function (html) { return new HtmlNode(__htmlParse(String(html || "")), -1); };
})();
"#;

struct Doc {
    html: Html,
    /// Node handles are indices into `ids`; -1 means the document root.
    ids: Vec<NodeId>,
    index: HashMap<NodeId, i64>,
}

impl Doc {
    fn new(html: Html) -> Self {
        let ids: Vec<NodeId> = html.tree.nodes().map(|n| n.id()).collect();
        let index = ids.iter().enumerate().map(|(i, id)| (*id, i as i64)).collect();
        Self { html, ids, index }
    }

    fn element(&self, node: i64) -> Option<ElementRef<'_>> {
        if node < 0 {
            return Some(self.html.root_element());
        }
        let id = *self.ids.get(node as usize)?;
        ElementRef::wrap(self.html.tree.get(id)?)
    }

    fn handle(&self, el: ElementRef<'_>) -> i64 {
        self.index.get(&el.id()).copied().unwrap_or(-1)
    }
}

#[derive(Default)]
struct Store {
    docs: Vec<Doc>,
    /// Compiled selectors, so a selector used in a loop is parsed once.
    selectors: HashMap<String, Rc<Selector>>,
}

type Shared = Rc<RefCell<Store>>;

fn throw(ctx: &Ctx<'_>, msg: &str) -> rquickjs::Error {
    rquickjs::Exception::throw_message(ctx, msg)
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Installs `parseHtml` and its native helpers into `ctx`.
pub fn install(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let store: Shared = Rc::default();
    let g = ctx.globals();

    let s = store.clone();
    g.set(
        "__htmlParse",
        Function::new(ctx.clone(), move |html: String| -> usize {
            let mut st = s.borrow_mut();
            st.docs.push(Doc::new(Html::parse_document(&html)));
            st.docs.len() - 1
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlSelect",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>,
                  doc: usize,
                  node: i64,
                  css: String,
                  limit: rquickjs::function::Opt<usize>|
                  -> rquickjs::Result<Vec<i64>> {
                let mut st = s.borrow_mut();
                let selector = match st.selectors.get(&css) {
                    Some(sel) => sel.clone(),
                    None => {
                        let sel = Selector::parse(&css).map_err(|e| {
                            throw(&ctx, &format!("Invalid CSS selector '{css}': {e}"))
                        })?;
                        let sel = Rc::new(sel);
                        st.selectors.insert(css.clone(), sel.clone());
                        sel
                    }
                };
                let Some(d) = st.docs.get(doc) else {
                    return Err(throw(&ctx, "parseHtml: unknown document"));
                };
                let Some(el) = d.element(node) else {
                    return Ok(Vec::new());
                };
                // The root handle searches the whole document, including <html> itself.
                let matches: Box<dyn Iterator<Item = ElementRef<'_>>> = if node < 0 {
                    Box::new(d.html.select(&selector))
                } else {
                    Box::new(el.select(&selector))
                };
                let limit = limit.0.unwrap_or(usize::MAX);
                Ok(matches.take(limit).map(|m| d.handle(m)).collect())
            },
        )?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlText",
        Function::new(ctx.clone(), move |doc: usize, node: i64, own: bool| -> String {
            let st = s.borrow();
            let Some(el) = st.docs.get(doc).and_then(|d| d.element(node)) else {
                return String::new();
            };
            if own {
                let direct: String = el
                    .children()
                    .filter_map(|c| match c.value() {
                        Node::Text(t) => Some(&**t),
                        _ => None,
                    })
                    .collect();
                collapse_ws(&direct)
            } else {
                collapse_ws(&el.text().collect::<String>())
            }
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlMarkup",
        Function::new(ctx.clone(), move |doc: usize, node: i64, outer: bool| -> String {
            let st = s.borrow();
            match st.docs.get(doc).and_then(|d| d.element(node)) {
                Some(el) if outer => el.html(),
                Some(el) => el.inner_html(),
                None => String::new(),
            }
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlAttr",
        Function::new(ctx.clone(), move |doc: usize, node: i64, name: String| -> String {
            let st = s.borrow();
            st.docs
                .get(doc)
                .and_then(|d| d.element(node))
                .and_then(|el| el.value().attr(&name).map(str::to_string))
                .unwrap_or_default()
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlHasAttr",
        Function::new(ctx.clone(), move |doc: usize, node: i64, name: String| -> bool {
            let st = s.borrow();
            st.docs
                .get(doc)
                .and_then(|d| d.element(node))
                .is_some_and(|el| el.value().attr(&name).is_some())
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlAttrs",
        Function::new(ctx.clone(), move |doc: usize, node: i64| -> HashMap<String, String> {
            let st = s.borrow();
            st.docs
                .get(doc)
                .and_then(|d| d.element(node))
                .map(|el| {
                    el.value()
                        .attrs()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect()
                })
                .unwrap_or_default()
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlTag",
        Function::new(ctx.clone(), move |doc: usize, node: i64| -> String {
            let st = s.borrow();
            st.docs
                .get(doc)
                .and_then(|d| d.element(node))
                .map(|el| el.value().name().to_string())
                .unwrap_or_default()
        })?,
    )?;

    let s = store.clone();
    g.set(
        "__htmlChildren",
        Function::new(ctx.clone(), move |doc: usize, node: i64| -> Vec<i64> {
            let st = s.borrow();
            let Some(d) = st.docs.get(doc) else {
                return Vec::new();
            };
            d.element(node)
                .map(|el| {
                    el.children()
                        .filter_map(ElementRef::wrap)
                        .map(|c| d.handle(c))
                        .collect()
                })
                .unwrap_or_default()
        })?,
    )?;

    let s = store;
    g.set(
        "__htmlParent",
        Function::new(ctx.clone(), move |doc: usize, node: i64| -> i64 {
            let st = s.borrow();
            let Some(d) = st.docs.get(doc) else {
                return -1;
            };
            d.element(node)
                .and_then(|el| el.parent())
                .and_then(ElementRef::wrap)
                .map_or(-1, |p| d.handle(p))
        })?,
    )?;

    ctx.eval::<(), _>(PRELUDE)
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Runtime};

    fn run(script: &str) -> String {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            super::install(&ctx).unwrap();
            ctx.eval::<String, _>(script).unwrap()
        })
    }

    #[test]
    fn selects_reads_text_attrs_and_walks_the_tree() {
        let out = run(r##"
            var doc = parseHtml('<ul id="l"><li class="a"><a href="/x">One <b>bold</b></a></li><li><a href="/y">Two</a></li></ul>');
            var links = doc.select("li a");
            JSON.stringify({
              n: links.length,
              hrefs: links.map(function (a) { return a.attr("href"); }),
              text: links[0].text(),
              own: links[0].ownText(),
              inner: links[1].html(),
              missing: doc.selectFirst("table"),
              noAttr: links[0].attr("title"),
              has: links[0].hasAttr("href"),
              tag: links[0].parent().tag(),
              cls: links[0].parent().attrs()["class"],
              kids: doc.selectFirst("#l").children().length,
              nested: doc.selectFirst("li.a").select("b")[0].text(),
            });
        "##);
        assert_eq!(
            out,
            r#"{"n":2,"hrefs":["/x","/y"],"text":"One bold","own":"One","inner":"Two","missing":null,"noAttr":"","has":true,"tag":"li","cls":"a","kids":2,"nested":"bold"}"#
        );
    }

    #[test]
    fn bad_selector_throws_a_readable_error() {
        let out = run(r#"
            try { parseHtml("<p></p>").select("p[["); "no error" } catch (e) { e.message }
        "#);
        assert!(out.starts_with("Invalid CSS selector 'p[['"), "{out}");
    }

    #[test]
    fn novelfire_home_returns_titles_and_covers() {
        let script = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../sources/novelfire/index.js"
        ))
        .unwrap();
        let html = r#"<html><body>
          <section class="container vspace">
            <div class="section-header"><h3>Recommends</h3></div>
            <ul class="novel-list">
              <li class="novel-item"><a title="Wizard of the Deep Sea" href="/book/wizard-of-the-deep-sea">
                <figure class="novel-cover"><img src="/server-1/wizard.jpg" data-src="/server-1/wizard.jpg"></figure>
                <h4 class="novel-title">Wizard of the Deep Sea</h4></a></li>
            </ul>
          </section>
          <section class="container vspace">
            <div class="section-header"><h3>Ranking</h3><a href="/ranking">See More</a></div>
            <div class="rank-container"><h3><span>Most Read</span></h3><ul>
              <li class="novel-item"><a title="Shadow Slave" href="/book/shadow-slave" class="item-cover">
                <div class="novel-cover"><img src="/server-1/shadow-slave.jpg"></div></a>
                <div class="item-body"><h4 class="novel-title"><a href="/book/shadow-slave">Shadow Slave</a></h4></div></li>
            </ul></div>
          </section>
          <section class="container vspace">
            <div class="section-header"><h3>Completed Stories</h3></div>
            <ul class="novel-list">
              <li class="novel-item"><a title="Lord &amp; Queen" href="/book/lord">
                <figure class="novel-cover"><img class="lazy" src="data:image/gif;base64,R0l" data-src="/server-1/lord.jpg"></figure></a>
                <div class="novel-stats"><span>4,525 Chapters</span></div></li>
            </ul>
          </section>
          <section class="container vspace latestReleaseNovel">
            <header class="section-header"><h3>Recently Added Chapters</h3></header>
          </section>
        </body></html>"#;

        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let json = ctx.with(|ctx| {
            super::install(&ctx).unwrap();
            ctx.eval::<(), _>(script).unwrap();
            ctx.globals().set("PAGE", html).unwrap();
            ctx.eval::<String, _>("JSON.stringify(parseHome(PAGE))").unwrap()
        });
        let sections: Vec<crate::models::HomeSection> = serde_json::from_str(&json).unwrap();

        let summary: Vec<_> = sections
            .iter()
            .map(|s| (s.title.as_str(), s.layout, s.books.len()))
            .collect();
        use crate::models::SectionLayout::*;
        assert_eq!(
            summary,
            [
                ("Recommends", Horizontal, 1),
                ("Ranking - Most Read", Ranking, 1),
                ("Completed Stories", Grid, 1),
            ]
        );
        let wizard = &sections[0].books[0];
        assert_eq!(wizard.id, "wizard-of-the-deep-sea");
        assert_eq!(wizard.title, "Wizard of the Deep Sea");
        assert_eq!(wizard.cover_url, "https://novelfire.net/server-1/wizard.jpg");
        let lord = &sections[2].books[0];
        assert_eq!(lord.title, "Lord & Queen");
        assert_eq!(lord.cover_url, "https://novelfire.net/server-1/lord.jpg");
        assert_eq!(lord.chapters_count, 4525);
    }

    #[test]
    fn home_books_still_accept_bare_ids() {
        let section: crate::models::HomeSection =
            serde_json::from_str(r#"{"title":"Old","layout":"grid","books":["a",{"id":"b","title":"B"}]}"#)
                .unwrap();
        let ids: Vec<_> = section.books.iter().map(|b| (b.id.as_str(), b.title.as_str())).collect();
        assert_eq!(ids, [("a", ""), ("b", "B")]);
    }

    /// novelfire's browse: the app's filter object reaches the script, becomes the
    /// site's query string, and the listing page parses into a `ResultsPage`.
    #[test]
    fn novelfire_browse_builds_url_and_parses_listing() {
        let script = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../sources/novelfire/index.js"
        ))
        .unwrap();
        let metadata: crate::models::SourceWithConfig = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../sources/novelfire/metadata.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let browse = metadata.config.browse.as_ref().expect("novelfire declares browse");

        use crate::models::FilterValue;
        let mut chosen = crate::models::FilterValues::new();
        chosen.insert("sort".into(), FilterValue::Text("rating-score-top".into()));
        chosen.insert("genres".into(), FilterValue::List(vec!["3".into(), "6".into()]));
        chosen.insert("status".into(), FilterValue::Text("not-an-option".into()));
        let filters = crate::models::resolve_filters(&browse.filters, &chosen);
        let filters_json = serde_json::to_string(&filters).unwrap();

        let page = r#"<ul>
          <li class="novel-item"><div class="cover-wrap"><a href="/book/free-fall"><figure class="novel-cover">
            <img class="lazy" src="data:image/gif;base64,R0l" data-src="/server-1/free-fall.jpg"></figure></a></div>
            <div class="item-body"><h4 class="novel-title text1row"><a href="/book/free-fall">Free Fall</a></h4>
            <div class="novel-stats"><div class="numberOf rating"><span class="info-rating star-wrap" data-rating="4.6"></span></div></div>
            <div class="novel-stats"><span>Rank 659</span><span>1,062 Chapters</span></div>
            <div class="novel-stats">Status: <span class="status cpl">Completed</span></div></div></li>
          <li class="novel-item"><a title="Sevens" href="/book/sevens"><img src="/server-1/sevens.jpg" class="novel-cover"></a></li>
        </ul>
        <a href="https://novelfire.net/search-adv?page=3" rel="next">Next</a>"#;

        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let (url, json) = ctx.with(|ctx| {
            super::install(&ctx).unwrap();
            ctx.globals().set("PAGE", page).unwrap();
            ctx.eval::<(), _>("var LAST_URL = ''; function fetchUrl(u) { LAST_URL = u; return PAGE; }")
                .unwrap();
            ctx.eval::<(), _>(script).unwrap();
            let get_browse: rquickjs::Function = ctx.globals().get("getBrowse").unwrap();
            let value: rquickjs::Value =
                crate::fetcher::call_listing(get_browse, None, &filters_json, 2).unwrap();
            let json = ctx.json_stringify(value).unwrap().unwrap().to_string().unwrap();
            (ctx.globals().get::<_, String>("LAST_URL").unwrap(), json)
        });

        assert!(url.starts_with("https://novelfire.net/search-adv?"), "{url}");
        for part in [
            "sort=rating-score-top",
            "status=-1", // invalid choice fell back to the default
            "categories%5B%5D=3",
            "categories%5B%5D=6",
            "page=2",
        ] {
            assert!(url.contains(part), "{part} missing from {url}");
        }

        let results: crate::models::ResultsPage = serde_json::from_str(&json).unwrap();
        assert!(results.has_next_page);
        let ids: Vec<_> = results.books.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["free-fall", "sevens"]);
        let first = &results.books[0];
        assert_eq!(first.title, "Free Fall");
        assert_eq!(first.cover_url, "https://novelfire.net/server-1/free-fall.jpg");
        assert_eq!(first.chapters_count, 1062);
        assert_eq!(first.rating, Some(4.6));
        assert_eq!(first.status.as_deref(), Some("Completed"));
        assert_eq!(results.books[1].title, "Sevens");
        assert_eq!(results.books[1].rating, None);
    }
}
