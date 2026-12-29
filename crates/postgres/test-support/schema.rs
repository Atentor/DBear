//! A committed, private namespace for integration tests whose editor transaction may roll back.
use database::{Command, Event, Profile};
use restgo_postgres::Session;
use std::{sync::mpsc, time::Duration};

pub struct TestSchema {
    sql: Session,
    events: mpsc::Receiver<()>,
    identifier: String,
    created: bool,
}

impl TestSchema {
    pub fn create(profile: &Profile, password: String, schema: &str) -> Self {
        let (wake, events) = mpsc::channel();
        let sql = Session::connect(profile.clone(), password, move || {
            let _ = wake.send(());
        });
        let mut db = Self {
            created: false,
            sql,
            events,
            identifier: format!("\"{}\"", schema.replace('"', "\"\"")),
        };
        assert!(matches!(db.next(), Event::Connected(_)));
        assert!(db.execute(&format!("CREATE SCHEMA {}", db.identifier)));
        db.created = true;
        db
    }

    fn next(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(15)).unwrap();
        self.sql.try_recv().unwrap()
    }

    fn execute(&self, statement: &str) -> bool {
        self.sql
            .send(Command::Execute(statement.to_owned()))
            .unwrap();
        matches!(self.next(), Event::Finished(_))
    }
}

impl Drop for TestSchema {
    fn drop(&mut self) {
        if !self.created {
            return;
        }
        let result = self.execute(&format!("DROP SCHEMA {} CASCADE", self.identifier));
        if !std::thread::panicking() {
            assert!(result);
        }
    }
}
