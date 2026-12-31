//! The mistakes of `tests/fixtures/questions/sample.md`, each in a text of its
//! own, for the tests of every way in (JD-179 AMD01-REQ-14).

/// A mistake in the marker of a question.
pub struct Mistake {
    /// A text that makes it, and no other.
    pub text: &'static str,
    /// The marker.
    pub marker: &'static str,
    /// What is wrong with it.
    pub message: &'static str,
    /// A right one.
    pub example: &'static str,
}

/// The line of each text that has the mistake.
pub const LINE: usize = 3;

pub const MISTAKES: [Mistake; 6] = [
    Mistake {
        text: "One question.\n\n- A choice with a space and no quotes: which place? <!-- ua:M-01 select:On the icon,Nowhere -->\n",
        marker: "<!-- ua:M-01 select:On the icon,Nowhere -->",
        message: "has the word \"the\", which JoeDocs does not know: a choice or a default with a space or a comma goes in double quotes",
        example: "<!-- ua:M-01 select:\"On the icon\",Nowhere -->",
    },
    Mistake {
        text: "One question.\n\n- Choices with a bar between them: which size? <!-- ua:M-02 select:Small|Large -->\n",
        marker: "<!-- ua:M-02 select:Small|Large -->",
        message: "has a bare \"|\", which ends a table's cell: put commas between the choices",
        example: "<!-- ua:M-02 select:Small,Large -->",
    },
    Mistake {
        text: "One question.\n\n- A word JoeDocs does not know: which day? <!-- ua:M-03 dropdown:Monday,Friday -->\n",
        marker: "<!-- ua:M-03 dropdown:Monday,Friday -->",
        message: "has the word \"dropdown:Monday,Friday\", which JoeDocs does not know",
        example: "<!-- ua:M-03 select:Red,Green default:Red -->",
    },
    Mistake {
        text: "Which year? <!-- ua:D-01 type:number -->\n\n- An ID that is used already: which month? <!-- ua:D-01 -->\n",
        marker: "<!-- ua:D-01 -->",
        message: "has the ID D-01, which another question of this file has: give each its own",
        example: "<!-- ua:D-01-2 -->",
    },
    Mistake {
        text: "One question.\n\n- A needed question with a default: which year? <!-- ua:M-04 required default:2027 -->\n",
        marker: "<!-- ua:M-04 required default:2027 -->",
        message: "is required, so it takes no default",
        example: "<!-- ua:M-04 required -->",
    },
    Mistake {
        text: "No question.\n\n<!-- ua:M-05 yesno -->\n",
        marker: "<!-- ua:M-05 yesno -->",
        message: "has no question beside it: write the marker after its question, in the same paragraph, list item, heading or table cell",
        example: "Shall we do it? <!-- ua:M-05 yesno -->",
    },
];

impl Mistake {
    /// What a write is told that has the mistake on `line`.
    pub fn refusal(&self, line: usize) -> String {
        let Self {
            marker,
            message,
            example,
            ..
        } = self;
        format!("line {line}: {marker} {message}. Write, for example: {example}")
    }
}
