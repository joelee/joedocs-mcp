use super::*;
use crate::document::links::{ShownText, body_links, first_heading, without_html_comments};

/// The maintainer's mock-up (JD-177 § 9): 19 questions, then 5 mistakes.
const SAMPLE: &str = include_str!("../../tests/fixtures/questions/sample.md");

/// The one question of `body`, which has no mistake.
fn one(body: &str) -> Question {
    let mut found = read(body);
    assert_eq!(found.mistakes, [], "{body}");
    assert_eq!(found.questions.len(), 1, "{body}");
    found.questions.remove(0)
}

/// The text of each question of `body`, which has no mistake.
fn texts(body: &str) -> Vec<String> {
    let found = read(body);
    assert_eq!(found.mistakes, [], "{body}");
    found.questions.into_iter().map(|q| q.text).collect()
}

/// The one mistake of `body`.
fn mistake(body: &str) -> Mistake {
    let mut found = read(body);
    assert_eq!(found.mistakes.len(), 1, "{body}: {found:?}");
    found.mistakes.remove(0)
}

fn select(choices: &[&str], strict: bool) -> Kind {
    Kind::Select {
        choices: choices.iter().map(|&c| c.to_owned()).collect(),
        strict,
    }
}

/// JD-177 § 12, "The marker": its five examples.
#[test]
fn the_five_examples_are_read() {
    let body = "\
- Which colour should the button be? <!-- ua:D-01 select:Red,Green,Blue default:Blue -->
- Where should the count be shown? <!-- ua:D-02 select:\"On the icon\",\"In the menu\",Nowhere required -->
- How many days should reminders be kept? <!-- ua:D-03 type:number default:30 -->
- Should we build phone reminders now? <!-- ua:D-04 yesno required -->
- What have we forgotten? <!-- ua:D-05 -->
";
    let found = read(body);
    assert_eq!(found.mistakes, []);
    let read: Vec<_> = found
        .questions
        .iter()
        .map(|q| {
            assert!(body[q.at.clone()].starts_with(&format!("<!-- ua:{}", q.id)));
            (
                (q.id.as_str(), q.line, q.text.as_str()),
                (&q.kind, q.suggestion.as_deref(), q.required),
            )
        })
        .collect();
    let (colours, places) = (
        select(&["Red", "Green", "Blue"], false),
        select(&["On the icon", "In the menu", "Nowhere"], false),
    );
    assert_eq!(
        read,
        [
            (
                ("D-01", 1, "Which colour should the button be?"),
                (&colours, Some("Blue"), false)
            ),
            (
                ("D-02", 2, "Where should the count be shown?"),
                (&places, None, true)
            ),
            (
                ("D-03", 3, "How many days should reminders be kept?"),
                (&Kind::Number, Some("30"), false)
            ),
            (
                ("D-04", 4, "Should we build phone reminders now?"),
                (&Kind::YesNo, None, true)
            ),
            (
                ("D-05", 5, "What have we forgotten?"),
                (&Kind::Text, None, false)
            ),
        ]
    );
}

/// AC-01: the mock-up's questions, each in another place.
#[test]
fn the_sample_has_its_nineteen_questions() {
    let found = read(SAMPLE);
    let read: Vec<(&str, &str)> = found
        .questions
        .iter()
        .map(|q| (q.id.as_str(), q.text.as_str()))
        .collect();
    assert_eq!(
        read,
        [
            ("D-01", "Which colour should the button be?"),
            ("D-02", "How often should a reminder go out?"),
            (
                "D-03",
                "People have asked for reminders on their phones as well. Doing so means one more\nservice to run and to pay for. Should we build phone reminders now?"
            ),
            ("D-04", "Should the old settings page stay for a month?"),
            (
                "D-05",
                "A tester wrote: \"I never know who a reminder is from.\"\nWhat name should reminders be sent under?"
            ),
            ("D-06", "How many days should sent reminders be kept?"),
            ("D-07", "Which sound should a reminder make?"),
            ("D-08", "Where should the count be shown?"),
            (
                "D-09",
                "Time of day for reminders · 09:00, as most people start then (Your answer)"
            ),
            ("D-10", "Should a phone make a sound?"),
            ("D-11", "Should a computer make a sound?"),
            ("D-12", "Writers (Gets reminders)"),
            ("D-13", "Writers (How often)"),
            ("D-14", "Which font should reminders use?"),
            ("D-15", "And which size, in pixels?"),
            (
                "D-16",
                "Which text should a reminder have? Two are ready:\n\n1. **The short one:** \"JD-12 waits for you.\"\n2. **The long one:** \"JD-12 has waited for your answer since Monday. Open it to answer.\"\n\nThe long one does not fit on a small phone's lock screen."
            ),
            ("D-17", "Should a reminder repeat when nobody has read it?"),
            (
                "D-18",
                "The link to the guide is [the help page](https://example.org/help). Which address should it have, **exactly** as written?"
            ),
            ("D-19", "What have we forgotten? Write as much as you like."),
        ]
    );
    let needed: Vec<&str> = found
        .questions
        .iter()
        .filter(|q| q.required)
        .map(|q| q.id.as_str())
        .collect();
    assert_eq!(needed, ["D-02", "D-03", "D-18"]);
    assert_eq!(found.questions[8].suggestion.as_deref(), Some("09:00"));
    assert_eq!(
        found.questions[17].kind,
        select(&["/help", "/guide", "/docs"], true)
    );
}

/// AC-02: the mock-up's mistakes, each with its marker, line and example.
#[test]
fn the_sample_has_its_mistakes() {
    let found = read(SAMPLE);
    let read: Vec<String> = found
        .mistakes
        .iter()
        .map(|m| format!("{} {}; {}", m.marker, m.message, m.example))
        .collect();
    assert_eq!(
        read,
        [
            "<!-- ua:M-01 select:On the icon,Nowhere --> has the word \"the\", which JoeDocs does not know: a choice or a default with a space or a comma goes in double quotes; <!-- ua:M-01 select:\"On the icon\",Nowhere -->",
            "<!-- ua:M-02 select:Small|Large --> has a bare \"|\", which ends a table's cell: put commas between the choices; <!-- ua:M-02 select:Small,Large -->",
            "<!-- ua:M-03 dropdown:Monday,Friday --> has the word \"dropdown:Monday,Friday\", which JoeDocs does not know; <!-- ua:M-03 select:Red,Green default:Red -->",
            "<!-- ua:D-01 --> has the ID D-01, which another question of this file has: give each its own; <!-- ua:D-01-2 -->",
            "<!-- ua:M-04 required default:2027 --> is required, so it takes no default; <!-- ua:M-04 required -->",
            "<!-- ua:M-05 yesno --> has no question beside it: write the marker after its question, in the same paragraph, list item, heading or table cell; Shall we do it? <!-- ua:M-05 yesno -->",
        ]
    );
    for m in &found.mistakes {
        let line = SAMPLE.lines().nth(m.line - 1).unwrap();
        assert!(line.contains(&m.marker), "{line}");
    }
}

/// D-06, D-07: what a write is refused for.
#[test]
fn a_write_is_refused_for_the_mistakes_it_makes() {
    let good = SAMPLE.split("## What a mistake").next().unwrap();
    assert_eq!(check(None, good), Ok(()));
    let refused = check(None, SAMPLE).unwrap_err().to_string();
    let line = 1 + SAMPLE
        .lines()
        .position(|line| line.contains("ua:M-01"))
        .unwrap();
    assert_eq!(
        refused,
        format!(
            "line {line}: <!-- ua:M-01 select:On the icon,Nowhere --> has the word \"the\", which JoeDocs does not know: a choice or a default with a space or a comma goes in double quotes. Write, for example: <!-- ua:M-01 select:\"On the icon\",Nowhere -->. 5 more markers have a mistake"
        )
    );
    // An old mistake does not stop an edit elsewhere.
    let edited = SAMPLE.replace("nineteen", "19");
    assert_eq!(check(Some(SAMPLE), &edited), Ok(()));
    // The same line further down is no new one.
    assert_eq!(check(Some(SAMPLE), &format!("New.\n\n{SAMPLE}")), Ok(()));
    // A new one beside the old ones is, and the only one named.
    let more = format!("{SAMPLE}\nWhich day? <!-- ua:M-06 type:date -->\n");
    let refused = check(Some(SAMPLE), &more).unwrap_err().to_string();
    assert!(refused.contains("ua:M-06"), "{refused}");
    assert!(!refused.contains("more marker"), "{refused}");
    // So is a changed one, still wrong.
    let changed = SAMPLE.replace("select:Small|Large", "select:Small|Big");
    assert!(
        check(Some(SAMPLE), &changed)
            .unwrap_err()
            .mistake
            .marker
            .contains("Small|Big")
    );
    // A copy of an old one is a new one.
    let copied = format!("{SAMPLE}\n- Which place? <!-- ua:M-02 select:Small|Large -->\n");
    let refused = check(Some(SAMPLE), &copied).unwrap_err().to_string();
    assert!(refused.contains("Small|Large"), "{refused}");
    // Taking a question away leaves its marker without one.
    let lost = "- <!-- ua:D-1 yesno -->\n";
    let refused = check(Some("- Now? <!-- ua:D-1 yesno -->\n"), lost)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("no question beside it"), "{refused}");
    let two = format!("{SAMPLE}\n- When? <!-- ua:M-7 x -->\n- Why? <!-- ua:M-8 y -->\n");
    let refused = check(Some(SAMPLE), &two).unwrap_err().to_string();
    assert!(
        refused.ends_with("1 more marker has a mistake"),
        "{refused}"
    );
}

/// Each rule of the marker's own words, with its message.
#[test]
fn each_rule_of_a_marker_has_its_message() {
    let long = "a".repeat(41);
    let choice = "a".repeat(201);
    let many: Vec<String> = (0..51).map(|n| n.to_string()).collect();
    let many = many.join(",");
    for (marker, message) in [
        ("ua:", "has no ID"),
        ("ua: yesno", "has no ID"),
        ("ua:select:Red,Green", "has no ID"),
        ("ua:D/1", "has the ID \"D/1\""),
        ("ua:D-é", "has the ID \"D-é\""),
        (&format!("ua:{long}"), "up to 40 letters, digits"),
        (
            "ua:D-1 select:\"Red,Green",
            "double quote that is not closed",
        ),
        ("ua:D-1 select:Red|Green", "a bare \"|\""),
        ("ua:D-1 default:a|b", "a bare \"|\""),
        ("ua:D-1 select", "select without choices"),
        ("ua:D-1 select:", "select without choices"),
        ("ua:D-1 select-strict:,", "select without choices"),
        ("ua:D-1 select:Red,Green,Red", "the choice \"Red\" twice"),
        (
            &format!("ua:D-1 select:{many}"),
            "51 choices: a question takes at most 50",
        ),
        (
            &format!("ua:D-1 select:{choice},b"),
            "a choice of 201 characters: at most 200",
        ),
        ("ua:D-1 type:date", "the word \"type:date\""),
        ("ua:D-1 yesno:yes", "the word \"yesno:yes\""),
        ("ua:D-1 required:true", "the word \"required:true\""),
        ("ua:D-1 default:On the icon", "goes in double quotes"),
        (
            "ua:D-1 yesno type:number",
            "two kinds of answer, yesno and type:number",
        ),
        (
            "ua:D-1 select:a,b yesno",
            "two kinds of answer, select and yesno",
        ),
        ("ua:D-1 default:a default:b", "two defaults"),
        ("ua:D-1 default:", "a default without a value"),
        ("ua:D-1 default:a,b", "a default of several values"),
        (
            "ua:D-1 yesno default:maybe",
            "the default \"maybe\", which is not yes or no",
        ),
        (
            "ua:D-1 type:number default:ten",
            "the default \"ten\", which is not a number",
        ),
        (
            "ua:D-1 type:number default:inf",
            "the default \"inf\", which is not a number",
        ),
        (
            "ua:D-1 select-strict:a,b default:c",
            "the default \"c\", which is not one of its choices",
        ),
        (
            "ua:D-1 required default:a",
            "is required, so it takes no default",
        ),
    ] {
        let found = mistake(&format!("Now? <!-- {marker} -->\n"));
        assert!(
            found.message.contains(message),
            "{marker}: {}",
            found.message
        );
        // What it shows is right.
        assert_eq!(
            read(&format!("Now? {}\n", found.example)).mistakes,
            [],
            "{marker}"
        );
    }
}

#[test]
fn a_marker_takes_what_the_rules_allow() {
    for (marker, kind, suggestion) in [
        ("ua:a.b_c-1", Kind::Text, None),
        ("ua: D-1 type:text", Kind::Text, None),
        (
            "ua:D-1 select: Red, Green , Blue",
            select(&["Red", "Green", "Blue"], false),
            None,
        ),
        (
            "ua:D-1 select:\"a \"\"b\"\", c\",d",
            select(&["a \"b\", c", "d"], false),
            None,
        ),
        (
            "ua:D-1 select:Red\\|Green,Blue",
            select(&["Red|Green", "Blue"], false),
            None,
        ),
        (
            "ua:D-1 select:Red,,Blue,",
            select(&["Red", "Blue"], false),
            None,
        ),
        (
            "ua:D-1 select:Red,Blue default:Pink",
            select(&["Red", "Blue"], false),
            Some("Pink"),
        ),
        (
            "ua:D-1 select:\"Yes -- always\",No",
            select(&["Yes -- always", "No"], false),
            None,
        ),
        ("ua:D-1 yesno default:Yes", Kind::YesNo, Some("yes")),
        (
            "ua:D-1 type:number default:-1.5",
            Kind::Number,
            Some("-1.5"),
        ),
        (
            "ua:D-1 default:\"In the menu\"",
            Kind::Text,
            Some("In the menu"),
        ),
        (
            "ua:D-1\n  default:\"In\n  the menu\"",
            Kind::Text,
            Some("In the menu"),
        ),
    ] {
        let question = one(&format!("Now? <!-- {marker} -->\n"));
        assert_eq!(question.kind, kind, "{marker}");
        assert_eq!(question.suggestion.as_deref(), suggestion, "{marker}");
        assert!(!question.required);
    }
    assert!(one("Now? <!--ua:D-1 required-->\n").required);
}

/// Where a marker stands, and the text that is its question.
#[test]
fn the_question_is_what_the_marker_stands_beside() {
    for (body, text) in [
        ("Now? <!-- ua:a -->", vec!["Now?"]),
        ("<!-- ua:a --> Now?", vec!["Now?"]),
        // A marker on a line of its own.
        (
            "Which\ncolour?\n<!-- ua:a -->\n\nMore.",
            vec!["Which\ncolour?"],
        ),
        ("Which colour?\n<!-- ua:a -->\nMore.", vec!["Which colour?"]),
        ("<!-- ua:a -->\nWhich colour?", vec!["Which colour?"]),
        (
            "- One\n- Which colour?\n<!-- ua:a -->\n\nMore.",
            vec!["Which colour?"],
        ),
        (
            "- Which colour?\n  <!-- ua:a -->\n- Two",
            vec!["Which colour?"],
        ),
        (
            "# Title\n<!-- ua:a -->\nWhich colour?",
            vec!["Which colour?"],
        ),
        // A line that starts with one, after a list, a quote or a table.
        ("- One\n<!-- ua:a --> Now?", vec!["Now?"]),
        ("> One\n<!-- ua:a --> Now?", vec!["Now?"]),
        ("| a |\n| - |\n| b |\n<!-- ua:a --> Now?", vec!["Now?"]),
        // An item without its sub-items, a task without its box.
        ("- [ ] Now? <!-- ua:a -->\n    - Or later.", vec!["Now?"]),
        ("1. Now?<!-- ua:a -->\n\n   More.", vec!["Now?"]),
        ("**Now?**<!-- ua:a -->", vec!["**Now?**"]),
        ("**Now? <!-- ua:a -->**", vec!["**Now? **"]),
        (
            "A \\* b? `c|d` \\[e] <!-- ua:a -->",
            vec!["A \\* b? `c|d` \\[e]"],
        ),
        ("Now? <!-- a note --> Or? <!-- ua:a -->", vec!["Now?  Or?"]),
        // Several in one block share it out.
        (
            "One? <!-- ua:a --> Two? <!-- ua:b -->",
            vec!["One?", "Two?"],
        ),
        (
            "<!-- ua:a --> One? <!-- ua:b --> Two?",
            vec!["One?", "Two?"],
        ),
        (
            "One? <!-- ua:a --> Two? <!-- ua:b --> Say.",
            vec!["One?", "Two?  Say."],
        ),
        // Callouts, whose first line is a title.
        ("> [!note] About\n> Now? <!-- ua:a -->", vec!["Now?"]),
        ("> [!question]- Now? <!-- ua:a -->\n> More.", vec!["Now?"]),
        ("> [!note]\n> Now? <!-- ua:a -->", vec!["Now?"]),
        (
            "> Now\n> or\n> later? <!-- ua:a -->",
            vec!["Now\nor\nlater?"],
        ),
        // Tables: the cell, or its row and heading, or its heading.
        (
            "| Q |\n| - |\n| Now \\| then? <!-- ua:a --> |",
            vec!["Now \\| then?"],
        ),
        ("| Which? |\n| - |\n| <!-- ua:a --> |", vec!["Which?"]),
        (
            "| | Now? |\n| - | - |\n| Me | <!-- ua:a --> |",
            vec!["Me (Now?)"],
        ),
        ("| | |\n| - | - |\n| Me | <!-- ua:a --> |", vec!["Me"]),
        (
            "| Q | A |\n| - | - |\n| Now? <!-- ua:a --> | <!-- ua:b --> |",
            vec!["Now?", "Now? (A)"],
        ),
        ("| Now? <!-- ua:a --> |\n| - |\n| b |", vec!["Now?"]),
        ("Q[^1]\n\n[^1]: Now? <!-- ua:a -->", vec!["Now?"]),
    ] {
        assert_asks(body, &text);
    }
}

/// `body` asks these questions, with a line break after it or not.
fn assert_asks(body: &str, text: &[&str]) {
    assert_eq!(texts(body), text, "{body}");
    assert_eq!(texts(&format!("{body}\n")), text, "{body}");
}

/// A closing marker ends a question longer than its paragraph.
#[test]
fn a_question_of_several_paragraphs_ends_at_its_closing_marker() {
    for (body, text) in [
        (
            "<!-- ua:a -->\nOne\n\n- two\n\n<!-- /ua:a -->\n\nThree",
            vec!["One\n\n- two"],
        ),
        (
            "<!-- ua:a --> One\n\ntwo? <!-- /ua:a --> <!-- ua:b --> Three?",
            vec!["One\n\ntwo?", "Three?"],
        ),
        (
            "<!-- ua:a --> One\n\ntwo? <!-- /ua:a --> Three? <!-- ua:b -->",
            vec!["One\n\ntwo?", "Three?"],
        ),
        (
            "Zero? <!-- ua:z --> <!-- ua:a --> One\n\ntwo? <!-- /ua:a -->",
            vec!["Zero?", "One\n\ntwo?"],
        ),
        ("<!-- ua:a --> One? <!-- /ua:a --> Two.", vec!["One?"]),
        (
            "<!-- ua:a -->\n| a |\n| - |\n| b |\n<!-- /ua:a -->\nMore.",
            vec!["| a |\n| - |\n| b |"],
        ),
        (
            "<!-- ua:a -->\n2. two\n3. three\n<!-- /ua:a -->",
            vec!["2. two\n3. three"],
        ),
        (
            "> <!-- ua:a -->\n> One\n>\n> two? <!-- /ua:a -->",
            vec!["One\n\ntwo?"],
        ),
        (
            "- <!-- ua:a --> One\n\n  two? <!-- /ua:a -->\n- b",
            vec!["One\n\ntwo?"],
        ),
    ] {
        assert_asks(body, &text);
    }
}

/// D-04 of JD-177: examples ask nothing, and a hidden marker neither.
#[test]
fn markers_in_code_and_hidden_ones_are_left_alone() {
    for body in [
        "`<!-- ua:D-1 -->`",
        "Write ``<!-- ua: -->`` after it.",
        "```\nNow? <!-- ua:D-1 x -->\n```",
        "~~~markdown\n<!-- ua:D-1 x -->\n~~~",
        "- a\n\n      <!-- ua:D-1 x -->",
        "Now? \\<!-- ua:D-1 x -->",
        "Now? &lt;!-- ua:D-1 x -->",
        "%% Now? <!-- ua:D-1 x --> %%",
        "<!-- a <!-- ua:D-1 x -->",
        "<!-- note: ua:D-1 x -->",
        "<!-- UA -->",
        "a ua:D-1 b",
        "",
    ] {
        let found = read(body);
        assert_eq!(
            (found.questions, found.mistakes),
            (vec![], vec![]),
            "{body}"
        );
    }
    // Beside one that asks.
    assert_eq!(
        texts("<!-- ua:a --> Is `<!-- ua:b x -->` right?"),
        ["Is `<!-- ua:b x -->` right?"]
    );
}

/// The rules on where a marker may stand, each with its message.
#[test]
fn a_marker_that_stands_wrongly_says_so() {
    for (body, message) in [
        ("<!-- ua:a -->", "no question beside it"),
        ("Now?\n\n<!-- ua:a -->", "no question beside it"),
        ("Now? <!-- ua:a --> <!-- ua:b -->", "no question beside it"),
        ("| <!-- ua:a --> |\n| - |\n| b |", "no question beside it"),
        (
            "| a |\n| - |\n| <!-- ua:a --> <!-- ua:b --> |",
            "no question beside it",
        ),
        ("<!-- ua:a --><!-- /ua:a -->", "no question beside it"),
        (
            "[Now? <!-- ua:a -->](https://example.org)",
            "stands inside a link or an image",
        ),
        (
            "![Now? <!-- ua:a -->](a.png)",
            "stands inside a link or an image",
        ),
        ("<div>\nNow? <!-- ua:a -->\n</div>", "stands in raw HTML"),
        (
            "Now? <!-- ua:a yesno\n\nMore. -->",
            "is cut in two by an empty line",
        ),
        (
            "| a | b |\n| - | - |\n| Now? <!-- ua:a select:x|y --> | c |",
            "a bare \"|\"",
        ),
        ("Now? <!-- ua:a yesno\n\nMore.", "never closes"),
        ("<!-- ua:a yesno\n\nMore.", "never closes"),
        (
            "Now? <!-- ua:a default:b--->",
            "a hyphen right before its end",
        ),
        (
            "Now? <!-- /ua:a -->",
            "closes a, which is not a question above it",
        ),
        ("Now? <!-- /ua: -->", "closes no question"),
        (
            "<!-- ua:a --> b <!-- /ua:a --> <!-- /ua:a -->",
            "closes a, which is closed already",
        ),
        (
            "<!-- ua:a --> b\n\nNow? <!-- ua:c -->\n\n<!-- /ua:a -->",
            "stands inside the question a",
        ),
        (
            "Which? <!-- ua:a -->\n\nOne.\n\n<!-- /ua:a -->",
            "goes before the first word of its question",
        ),
        (
            "| a |\n| - |\n| <!-- ua:a --> b |\n\nMore. <!-- /ua:a -->",
            "ends outside the table's cell it starts in",
        ),
    ] {
        let found = mistake(body);
        assert!(found.message.contains(message), "{body}: {}", found.message);
        assert!(
            body.contains(found.marker.trim_end_matches('…')),
            "{body}: {}",
            found.marker
        );
        let example = if found.example.contains("/ua:") {
            found.example.clone()
        } else {
            format!("Now? {}", found.example)
        };
        assert_eq!(texts(&example).len(), 1, "{body}: {example}");
    }
}

/// D-05: the limits.
#[test]
fn a_file_and_a_question_have_their_limits() {
    let list = |n: usize| -> String {
        let lines: Vec<String> = (1..=n)
            .map(|n| format!("- Now? <!-- ua:q{n} yesno -->\n"))
            .collect();
        lines.concat()
    };
    assert_eq!(texts(&list(100)).len(), 100);
    let refused = check(None, &list(101)).unwrap_err().to_string();
    assert!(
        refused.starts_with(
            "line 101: <!-- ua:q101 yesno --> is question 101 of this file, which holds at most 100"
        ),
        "{refused}"
    );
    // One with too many can still be edited, and shortened.
    assert_eq!(
        check(Some(&list(102)), &format!("{}\nMore.\n", list(102))),
        Ok(())
    );
    assert_eq!(check(Some(&list(102)), &list(101)), Ok(()));
    assert!(check(Some(&list(101)), &list(102)).is_err());

    let ask = |n: usize| format!("{} <!-- ua:a -->", "é".repeat(n));
    assert_eq!(texts(&ask(10_000)).len(), 1);
    assert!(
        mistake(&ask(10_001))
            .message
            .contains("a question of 10001 characters: at most 10000")
    );
    let suggest = |n: usize| format!("Now? <!-- ua:a default:{} -->", "é".repeat(n));
    assert_eq!(texts(&suggest(10_000)).len(), 1);
    let found = mistake(&suggest(10_001));
    assert!(
        found
            .message
            .contains("a default of 10001 characters: at most 10000")
    );
    assert!(found.marker.chars().count() < 250, "{}", found.marker);
}

/// D-08, but for links, which need the store.
#[test]
fn the_same_question_has_the_same_words_kind_and_choices() {
    let asked = one("Which colour\nshould it be? <!-- ua:a select:Red,Blue default:Red -->");
    for same in [
        "Which colour should  it be? <!-- ua:a select:Red,Blue default:Red -->",
        "- Which\n  colour should it be? <!-- ua:a select:Red,Blue default:Blue -->",
        "> Which\n> colour should it be? <!-- ua:a select:Red,Blue required -->",
        "<!-- ua:a select: \"Red\" , Blue --> Which colour should it be? <!-- why -->",
    ] {
        assert!(asked.is_same(&one(same)), "{same}");
    }
    for changed in [
        "Which colours should it be? <!-- ua:a select:Red,Blue -->",
        "Which colour ~~should~~ it be? <!-- ua:a select:Red,Blue -->",
        "Which colour should it be? <!-- ua:a select:Red,Green -->",
        "Which colour should it be? <!-- ua:a select:Red,Blue,Green -->",
        "Which colour should it be? <!-- ua:a select-strict:Red,Blue -->",
        "Which colour should it be? <!-- ua:a -->",
    ] {
        assert!(!asked.is_same(&one(changed)), "{changed}");
    }
}

/// The page, the links and the headings see the text without its markers.
#[test]
fn a_marker_leaves_the_text_around_it_as_markdown() {
    let body =
        "<!-- ua:a yesno --> Shall [[Page]] and JD-1 have **more**?\n\n# Now? <!-- ua:b -->\n";
    let links: Vec<String> = body_links(body).into_iter().map(|l| l.target).collect();
    assert_eq!(links, ["Page", "JD-1"]);
    assert_eq!(first_heading(body).as_deref(), Some("Now?"));
    assert_eq!(
        without_html_comments(body),
        " Shall [[Page]] and JD-1 have **more**?\n\n# Now? \n"
    );
    let html = |body: &str| {
        let mut out = String::new();
        pulldown_cmark::html::push_html(&mut out, ShownText::of(body).events().into_iter());
        out
    };
    for (body, shown) in [
        ("<!-- ua:a --> **Now**?", "<p> <strong>Now</strong>?</p>\n"),
        (
            "**Now?**<!-- ua:a --> b",
            "<p><strong>Now?</strong> b</p>\n",
        ),
        ("Now?\n<!-- ua:a -->\n", "<p>Now?</p>\n"),
        ("Now?\n<!-- ua:a -->\nMore.", "<p>Now?</p>\n<p>More.</p>\n"),
        ("<!-- ua:a -->\nNow?\n\n<!-- /ua:a -->\n", "<p>Now?</p>\n"),
        (
            "a\n\n<!-- ua:a -->\n    code\n",
            "<p>a</p>\n<pre><code>code\n</code></pre>\n",
        ),
        (
            "<!-- ua:a -->\n2. two\n",
            "<ol start=\"2\">\n<li>two</li>\n</ol>\n",
        ),
        (
            "\u{F0000} &#xF0001; b <!-- ua:a -->",
            "<p>\u{F0000} \u{F0001} b </p>\n",
        ),
        (
            "`<!-- ua:a -->` b <!-- ua:c -->",
            "<p><code>&lt;!-- ua:a --&gt;</code> b </p>\n",
        ),
        (
            "<!-- ua:a --> `<!-- ua:b -->` c",
            "<p> <code>&lt;!-- ua:b --&gt;</code> c</p>\n",
        ),
        ("<div><!-- ua:a --></div>", "<div></div>"),
    ] {
        assert_eq!(html(body), shown, "{body}");
    }
}

/// Reading stays quick for a text full of markers.
#[test]
fn many_markers_are_read_at_once() {
    let body = "`<!-- ua:a -->` <!-- ua:a --> <!-- /ua:a -->\n<!-- ua:b --> `\n".repeat(20_000);
    let found = read(&body);
    assert_ne!(found.mistakes, []);
}

/// Whatever stands around the markers, the characters in their place show
/// nowhere, every question and mistake is written where it says, and what
/// is read does not depend on the reader's own characters in the text.
#[test]
fn the_characters_in_the_place_of_markers_never_show() {
    const PARTS: [&str; 36] = [
        "<!-- ua:a -->",
        "<!-- ua:b yesno -->",
        "<!-- /ua:a -->",
        "<!-- ua:c x\n\ny -->",
        "<!-- ua:d",
        "<!-- note -->",
        "-->",
        "\n",
        "\n\n",
        "\n    ",
        "\n> ",
        "\n- ",
        "\n2. ",
        "\n# ",
        "\n| a | b |\n| - | - |\n| ",
        " | ",
        " |\n",
        "`",
        "```\n",
        "\n~~~\n",
        "**",
        "==",
        "%%",
        "[",
        "](https://example.org)",
        "[[Page",
        "]]",
        "((JD-1/items/x",
        "))",
        "<div>",
        "</div>",
        "\\",
        "Now? ",
        "JD-12",
        "\u{F0000}",
        "&#xF0001;",
    ];
    let mut seed = 7_u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        usize::try_from(seed >> 33).unwrap() % n
    };
    let own = |text: &str| -> Vec<char> { text.chars().filter(|c| *c >= '\u{F0000}').collect() };
    let mut asked = 0;
    for _ in 0..4_000 {
        let body: String = (0..=next(14)).map(|_| PARTS[next(PARTS.len())]).collect();
        let found = read(&body);
        for q in &found.questions {
            assert!(body[q.at.clone()].starts_with("<!-- ua:"), "{body:?}");
            assert_eq!(
                q.line,
                1 + body[..q.at.start].matches('\n').count(),
                "{body:?}"
            );
            assert!(!q.text.is_empty(), "{body:?}");
            // Without a mistake beside it, other programs hide it as well: to
            // Markdown it is a comment.
            let hidden = !found.mistakes.is_empty()
                || Parser::new_ext(&body, markdown_options())
                    .into_offset_iter()
                    .any(|(event, at)| {
                        matches!(event, Event::InlineHtml(_) | Event::Start(Tag::HtmlBlock))
                            && at.start <= q.at.start
                            && at.end >= q.at.end
                    });
            assert!(hidden, "{body:?}: {q:?}");
            asked += usize::from(found.mistakes.is_empty());
        }
        for m in &found.mistakes {
            assert!(body.contains(m.marker.as_str()), "{body:?}: {m:?}");
        }
        assert_eq!(check(Some(&body), &body), Ok(()), "{body:?}");
        let mut html = String::new();
        pulldown_cmark::html::push_html(&mut html, ShownText::of(&body).events().into_iter());
        for shown in [html.as_str(), &without_html_comments(&body)] {
            let known = own(&body);
            assert!(
                own(shown)
                    .iter()
                    .all(|c| known.contains(c) || *c == '\u{F0001}'),
                "{body:?}: {shown:?}"
            );
            assert!(!shown.contains("xF0002"), "{body:?}: {shown:?}");
        }
        for page in crate::document::links::wiki_pages(&body) {
            if let Some(at) = page.at {
                assert_eq!(&body[at], page.page, "{body:?}");
            }
        }
    }
    assert!(asked > 300, "{asked}");
}

#[test]
fn a_question_knows_where_its_closing_marker_is() {
    let body = "<!-- ua:D-1 --> Long.\n\nMore? <!-- /ua:D-1 -->\n\nShort? <!-- ua:D-2 -->";
    let found = read(body).questions;
    let ends = |n: usize| found[n].ends.clone().map(|at| &body[at]);
    assert_eq!(ends(0), Some("<!-- /ua:D-1 -->"));
    assert_eq!(ends(1), None);
}
