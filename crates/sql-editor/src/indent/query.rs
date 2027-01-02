//! Query grammar within one parenthesis scope. Nested queries get their own
//! clause context and restore the enclosing one at the matching close.
use super::INDENT;

#[derive(Clone, Copy, PartialEq, Default)]
enum Command {
    #[default]
    Other,
    Select,
    Insert,
    Delete,
    Update,
    Merge(Merge),
}

#[derive(Clone, Copy, PartialEq)]
enum Merge {
    Target,
    Source,
    Join,
    Condition,
    Action,
    Tail,
}

#[derive(Default)]
pub(super) struct Scope {
    pub(super) level: usize,
    pub(super) expression: bool,
    between: usize,
    pub(super) cte: bool,
    query_level: Option<usize>,
    command: Command,
    list_column: Option<usize>,
}

// SELECT, UPDATE, DELETE and INSERT all end in the sixth column. Keep
// that edge fixed even when a longer keyword is typed later in the query.
const KEYWORD_WIDTH: usize = "SELECT".len();

pub(super) fn query_head(word: &str) -> bool {
    Command::head(word).is_some()
}

impl Command {
    fn head(word: &str) -> Option<Self> {
        Some(match word {
            "SELECT" => Self::Select,
            "INSERT" => Self::Insert,
            "DELETE" => Self::Delete,
            "UPDATE" => Self::Update,
            "MERGE" => Self::Merge(Merge::Target),
            _ => return None,
        })
    }
}

impl Scope {
    pub(super) fn new(level: usize, expression: bool) -> Self {
        Self {
            level,
            expression,
            ..Default::default()
        }
    }

    fn aligned(&self) -> bool {
        self.query_level == Some(self.level)
    }

    // A MERGE branch contains a command without a terminating semicolon.
    // Close that extra level before the next arm, even inside a PL block.
    // CASE has its own level so its WHEN/THEN never reach this state.
    pub(super) fn merge_boundary(&mut self, word: &str, next: &str) -> bool {
        let Command::Merge(phase) = self.command else {
            return false;
        };
        if !self.aligned() {
            return false;
        }
        let tail = word == "RETURNING" || word == "LOG" && next.eq_ignore_ascii_case("errors");
        if phase == Merge::Action && (tail || matches!(word, "WHEN" | ";")) {
            self.level -= 1;
            self.query_level = Some(self.level);
        }
        if tail {
            self.command = Command::Merge(Merge::Tail);
        }
        matches!(word, "WHEN" | "THEN")
    }

    fn merge_clause(&mut self, phase: Merge, word: &str) -> Option<usize> {
        use Merge::*;
        let next = match (phase, word) {
            (Target, "USING") => Source,
            (Source, "ON") => Join,
            (_, "WHEN") => Condition,
            (Condition, "THEN") => {
                self.level += 1;
                self.query_level = Some(self.level);
                self.command = Command::Merge(Action);
                return None;
            }
            (Action, "UPDATE" | "INSERT" | "DELETE" | "DO" | "SET" | "WHERE" | "VALUES")
            | (Tail, "RETURNING" | "LOG") => phase,
            _ => return None,
        };
        self.command = Command::Merge(next);
        Some(self.level)
    }

    // Only a query starts clauses. FROM in EXTRACT, ORDER BY in OVER, and
    // the second half of BETWEEN are part of their expressions.
    pub(super) fn clause(
        &mut self,
        word: &str,
        prev: &str,
        next: &str,
        oracle: bool,
    ) -> Option<usize> {
        let follows = |s: &str| next.eq_ignore_ascii_case(s);
        let insert_select = self.command == Command::Insert && word == "SELECT";
        if !self.expression
            && !matches!(self.command, Command::Merge(_))
            && prev != "FOR"
            && let Some(command) = Command::head(word)
            && (word != "MERGE" || self.command == Command::Other || follows("into"))
        {
            self.query_level = Some(self.level);
            self.list_column = None;
            self.command = command;
        } else if word == "LOOP" {
            // A FOR ... IN SELECT header ends at the same depth as its body.
            self.query_level = None;
        }
        if let Command::Merge(phase) = self.command
            && self.aligned()
            && !matches!(word, "MERGE" | "BETWEEN" | "AND" | "OR")
        {
            return self.merge_clause(phase, word);
        }
        match word {
            "BETWEEN" => self.between += 1,
            "AND" if self.between > 0 => self.between -= 1,
            "OR" if matches!(prev, "CREATE" | "INSERT") => (),
            "AND" | "OR" => return Some(self.level + usize::from(!self.aligned())),
            _ if self.expression => (),
            "WITH" if matches!(prev, "" | ";" | "(" | "AS" | "BEGIN" | "EXPLAIN") => {
                self.cte = true
            }
            _ if query_head(word) && self.cte && prev == ")" => {
                self.cte = false;
                return Some(self.level);
            }
            "SELECT" if insert_select => return Some(self.level),
            "SELECT"
                if matches!(
                    prev,
                    "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "ALL" | "AS" | ")"
                ) =>
            {
                return Some(self.level);
            }
            "FROM" if matches!(prev, "DISTINCT" | "DELETE") => (),
            "INTO" if self.command == Command::Select && prev != "COLLECT" => {
                return Some(self.level);
            }
            "USING" if self.command == Command::Delete && !oracle => return Some(self.level),
            "FOR" if follows("update") || follows("share") || follows("key") || follows("no") => {
                return Some(self.level);
            }
            "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "NATURAL"
                if prev != "NATURAL"
                    && (follows("join")
                        || follows("outer")
                        || follows("apply")
                        || follows("left")
                        || follows("right")
                        || follows("inner")
                        || next.is_empty()) =>
            {
                return Some(self.level);
            }
            "JOIN"
                if matches!(
                    prev,
                    "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "NATURAL" | "OUTER"
                ) => {}
            "GROUP" | "ORDER" if !(follows("by") || follows("siblings") || next.is_empty()) => (),
            "SET" if matches!(prev, "CHARACTER" | "RESULT") => (),
            "FETCH" if !follows("first") && !follows("next") => (),
            "ON" if follows("conflict") => return Some(self.level),
            "FROM" | "JOIN" | "WHERE" | "GROUP" | "HAVING" | "ORDER" | "WINDOW" | "UNION"
            | "INTERSECT" | "EXCEPT" | "LIMIT" | "OFFSET" | "FETCH" | "VALUES" | "RETURNING"
            | "SET" => return Some(self.level),
            "START" if oracle && follows("with") => return Some(self.level),
            "CONNECT" if oracle && follows("by") => return Some(self.level),
            "MINUS" if oracle => return Some(self.level),
            _ => (),
        }
        None
    }

    // Horizontal padding is local to a query. It never changes the block
    // depth used by CASE, procedural statements or a nested SELECT.
    pub(super) fn padding(&mut self, word: &str, clause: bool, continued: bool) -> usize {
        if !self.aligned() {
            return 0;
        }
        if clause || word == "SELECT" {
            self.list_column = match word {
                "SELECT" | "FROM" | "INTO" | "SET" | "VALUES" => Some(KEYWORD_WIDTH + 1),
                "GROUP" | "ORDER" => Some(KEYWORD_WIDTH + " BY ".len()),
                _ => None,
            };
            let width = match self.command {
                Command::Merge(Merge::Tail) => 0,
                Command::Merge(phase) if phase != Merge::Action => "MERGE".len(),
                _ => KEYWORD_WIDTH,
            };
            return width.saturating_sub(word.len());
        }
        if continued {
            // A comma continuation already carries one structural indent.
            return self
                .list_column
                .unwrap_or_default()
                .saturating_sub(INDENT.len());
        }
        0
    }
}
