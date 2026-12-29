//! Several PCs and a coordinator that only passes sealed messages on.
use super::*;
use crate::chat::SyncReply;

const NET: &str = "fingerprint";

struct Pc {
    chat: Chat,
    shown: Vec<Shown>,
    _dir: tempfile::TempDir,
}

struct Net {
    pcs: BTreeMap<String, Pc>,
    now: u64,
    /// Everything the coordinator ever saw.
    seen: String,
    /// PCs that are not reachable now, with what waits for them.
    offline: BTreeSet<String>,
    queue: Vec<(String, Delivery)>,
}

impl Net {
    fn new(names: &[&str]) -> Self {
        let now = 1_800_000_000_000;
        let mut net = Self {
            pcs: BTreeMap::new(),
            now,
            seen: String::new(),
            offline: BTreeSet::new(),
            queue: vec![],
        };
        for name in names {
            net.join(name);
        }
        net.settle();
        net
    }

    fn join(&mut self, name: &str) {
        let dir = tempfile::tempdir().unwrap();
        let chat = Chat::open(
            &dir.path().join("config.json"),
            name,
            Some(NET.into()),
            self.now,
        )
        .unwrap();
        assert_eq!(chat.settings().unwrap().notices, Notices::Direct);
        chat.save("settings", &Settings::default()).unwrap();
        self.pcs.insert(
            name.into(),
            Pc {
                chat,
                shown: vec![],
                _dir: dir,
            },
        );
    }

    fn people(&self) -> Vec<Person> {
        self.pcs
            .iter()
            .map(|(name, pc)| Person {
                node_id: name.clone(),
                name: name.to_uppercase(),
                online: !self.offline.contains(name),
                borrowed: false,
                card: pc.chat.card().unwrap(),
            })
            .collect()
    }

    /// Everyone syncs until nothing moves.
    fn settle(&mut self) {
        for _ in 0..8 {
            let people = self.people();
            for (name, pc) in &mut self.pcs {
                if self.offline.contains(name) {
                    continue;
                }
                let (mine, rest): (Vec<_>, Vec<_>) =
                    self.queue.drain(..).partition(|(to, _)| to == name);
                self.queue = rest;
                let asked = pc.chat.open_ids().unwrap();
                let waiting = asked
                    .iter()
                    .map(|id| {
                        let still = self
                            .queue
                            .iter()
                            .filter(|(_, d)| d.id == *id)
                            .map(|(to, _)| to.clone())
                            .collect();
                        (id.clone(), still)
                    })
                    .collect();
                let reply = SyncReply {
                    people: people.clone(),
                    messages: mine.into_iter().map(|(_, d)| d).collect(),
                    more: false,
                    waiting,
                    refused: BTreeMap::new(),
                };
                let (shown, _, trouble) = pc.chat.synced(&asked, reply, self.now).unwrap();
                assert!(trouble.is_none(), "{trouble:?}");
                pc.shown.extend(shown);
                for envelope in pc.chat.outgoing(self.now).unwrap() {
                    self.seen
                        .push_str(&serde_json::to_string(&envelope).unwrap());
                    for key in &envelope.keys {
                        self.queue.push((
                            key.to.clone(),
                            Delivery {
                                schema_version: 2,
                                id: envelope.id.clone(),
                                from_node: name.clone(),
                                at_ms: self.now,
                                body: envelope.body.clone(),
                                key: key.clone(),
                            },
                        ));
                    }
                    let reply = SendReply {
                        at_ms: self.now,
                        refused: vec![],
                    };
                    pc.chat.sent(&envelope.id, &reply).unwrap();
                }
            }
        }
    }

    /// What a room's members know it by.
    fn nonce(&self, room: &str) -> String {
        let id = room.trim_start_matches("room:");
        let found = |pc: &Pc| pc.chat.rooms().unwrap().remove(id);
        self.pcs.values().find_map(found).unwrap().nonce
    }

    fn deliver(&mut self, to: &str, delivery: Delivery) {
        self.queue.push((to.into(), delivery));
        self.settle();
    }

    fn run(&mut self, pc: &str, command: Value) -> Result<Value> {
        self.now += 1000;
        let command: Command = serde_json::from_value(command).unwrap();
        let value = self.pcs[pc].chat.execute(&command, self.now)?.0;
        self.settle();
        Ok(value)
    }

    fn send(&mut self, pc: &str, conversation: &str, text: &str) -> String {
        let command = json!({"operation":"send","conversation":conversation,"text":text});
        self.run(pc, command).unwrap()["message"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn messages(&self, pc: &str, conversation: &str) -> Vec<Value> {
        let value = self.pcs[pc].chat.messages(conversation, None, 100).unwrap();
        value["messages"].as_array().unwrap().clone()
    }

    fn texts(&self, pc: &str, conversation: &str) -> Vec<String> {
        self.messages(pc, conversation)
            .iter()
            .filter(|m| m["kind"] == "text")
            .map(|m| m["text"].as_str().unwrap().to_owned())
            .collect()
    }

    fn conversation(&self, pc: &str, id: &str) -> Value {
        let state = self.pcs[pc].chat.state().unwrap();
        state["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn person(&self, pc: &str, node: &str) -> Value {
        let state = self.pcs[pc].chat.state().unwrap();
        state["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["node_id"] == node)
            .cloned()
            .unwrap()
    }

    fn room(&mut self, owner: &str, members: &[&str]) -> String {
        let command = json!({"operation":"room_create","name":"Plans","members":members});
        self.run(owner, command).unwrap()["conversation"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn code(error: anyhow::Error) -> &'static str {
    error.downcast_ref::<Refused>().map_or("", |r| r.code)
}

#[test]
fn a_direct_message_reaches_only_its_pc_and_the_coordinator_sees_no_text() {
    let mut net = Net::new(&["a", "b", "c"]);
    net.send("a", "pc:b", "meet at nine");
    assert_eq!(net.texts("b", "pc:a"), ["meet at nine"]);
    assert_eq!(net.texts("a", "pc:b"), ["meet at nine"]);
    for conversation in ["pc:a", "pc:b", "everyone"] {
        assert!(net.texts("c", conversation).is_empty());
    }
    net.send("a", "everyone", "hello all");
    assert_eq!(net.texts("b", "everyone"), ["hello all"]);
    assert_eq!(net.texts("c", "everyone"), ["hello all"]);
    assert!(!net.seen.contains("meet") && !net.seen.contains("hello"));
    assert_eq!(net.pcs["b"].shown[0].title, "A (to you)");
    assert_eq!(net.messages("a", "pc:b")[0]["state"], "delivered");
    assert!(
        net.run(
            "a",
            json!({"operation":"send","conversation":"pc:a","text":"x"})
        )
        .is_err()
    );
}

#[test]
fn replies_likes_delete_unread_and_seen() {
    let mut net = Net::new(&["a", "b"]);
    let first = net.send("a", "pc:b", "one");
    assert_eq!(net.conversation("b", "pc:a")["unread"], 1);
    let revision = net.conversation("a", "pc:b")["revision"].clone();
    net.run("b", json!({"operation":"like","message":first,"on":true}))
        .unwrap();
    assert_eq!(net.messages("a", "pc:b")[0]["likes"], json!(["b"]));
    assert_ne!(net.conversation("a", "pc:b")["revision"], revision);
    net.run(
        "b",
        json!({"operation":"read","conversation":"pc:a","message":first}),
    )
    .unwrap();
    assert_eq!(net.conversation("b", "pc:a")["unread"], 0);
    assert_eq!(net.messages("a", "pc:b")[0]["seen_by"], json!(["b"]));
    net.run(
        "b",
        json!({"operation":"send","conversation":"pc:a","text":"two","reply_to":first}),
    )
    .unwrap();
    assert_eq!(net.messages("a", "pc:b")[1]["reply_to"], json!(first));
    assert!(
        net.run("b", json!({"operation":"delete","message":first}))
            .is_err(),
        "not b's message"
    );
    net.run("a", json!({"operation":"delete","message":first}))
        .unwrap();
    for (pc, conversation) in [("a", "pc:b"), ("b", "pc:a")] {
        let message = &net.messages(pc, conversation)[0];
        assert_eq!(
            (&message["deleted"], &message["text"]),
            (&json!(true), &json!(""))
        );
    }
}

#[test]
fn sending_again_with_the_same_client_id_posts_once() {
    let mut net = Net::new(&["a", "b"]);
    let command = json!({"operation":"send","conversation":"pc:b","text":"once",
        "client_id":new_id()});
    let first = net.run("a", command.clone()).unwrap();
    let again = net.run("a", command).unwrap();
    assert_eq!(first["message"]["id"], again["message"]["id"]);
    assert_eq!(net.texts("b", "pc:a"), ["once"]);
}

#[test]
fn a_pc_that_was_offline_gets_it_later_and_a_new_pc_gets_no_old_talk() {
    let mut net = Net::new(&["a", "b"]);
    net.offline.insert("b".into());
    let id = net.send("a", "pc:b", "for later");
    assert_eq!(net.messages("a", "pc:b")[0]["waiting_for"], json!(["b"]));
    let gone = net.send("a", "pc:b", "never mind");
    net.run("a", json!({"operation":"delete","message":gone}))
        .unwrap();
    net.join("new");
    net.offline.clear();
    net.settle();
    net.settle();
    assert_eq!(net.texts("b", "pc:a")[0], "for later");
    assert!(!net.texts("b", "pc:a").contains(&"never mind".to_owned()));
    assert_eq!(net.messages("a", "pc:b")[0]["id"], json!(id));
    assert_eq!(net.messages("a", "pc:b")[0]["state"], "delivered");
    assert!(net.texts("new", "everyone").is_empty());
}

#[test]
fn rooms_reach_members_only_and_only_the_owner_changes_them() {
    let mut net = Net::new(&["a", "b", "c", "d"]);
    let room = net.room("a", &["b", "c"]);
    net.send("b", &room, "secret plan");
    assert_eq!(net.texts("a", &room), ["secret plan"]);
    assert_eq!(net.texts("c", &room), ["secret plan"]);
    assert!(net.conversation("d", &room).is_null());
    assert!(!net.seen.contains("Plans"));
    assert!(
        net.run(
            "b",
            json!({"operation":"room_set","conversation":room,"name":"mine"})
        )
        .is_err()
    );
    // c out, d in: c keeps the old, d gets only the new.
    net.run(
        "a",
        json!({"operation":"room_set","conversation":room,"members":["b","d"]}),
    )
    .unwrap();
    net.send("b", &room, "after the change");
    assert_eq!(net.texts("c", &room), ["secret plan"]);
    assert_eq!(net.texts("d", &room), ["after the change"]);
    assert_eq!(net.conversation("c", &room)["left"], true);
    assert_eq!(net.conversation("c", &room)["members"], json!([]));
    let refused = net.run(
        "c",
        json!({"operation":"send","conversation":room,"text":"x"}),
    );
    assert_eq!(code(refused.unwrap_err()), "not_member");
    // Leaving is told to the owner, who tells the rest.
    net.run("d", json!({"operation":"room_leave","conversation":room}))
        .unwrap();
    assert_eq!(net.conversation("b", &room)["members"], json!(["a", "b"]));
    net.run("a", json!({"operation":"room_leave","conversation":room}))
        .unwrap();
    assert_eq!(net.conversation("b", &room)["left"], true);
    assert_eq!(net.conversation("b", &room)["members"], json!([]));
}

#[test]
fn an_offline_writer_cannot_reach_someone_added_or_removed_meanwhile() {
    let mut net = Net::new(&["a", "b", "c", "d"]);
    let room = net.room("a", &["b", "c"]);
    net.offline.insert("b".into());
    net.run(
        "b",
        json!({"operation":"send","conversation":room,"text":"written before"}),
    )
    .unwrap();
    net.run(
        "a",
        json!({"operation":"room_set","conversation":room,"members":["b","d"]}),
    )
    .unwrap();
    net.offline.clear();
    net.settle();
    assert_eq!(net.texts("a", &room), ["written before"]);
    assert!(net.texts("c", &room).is_empty(), "removed");
    assert!(net.texts("d", &room).is_empty(), "added later");
}

#[test]
fn a_member_that_missed_a_room_change_asks_the_owner() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["b"]);
    net.offline.insert("b".into());
    net.run(
        "a",
        json!({"operation":"room_set","conversation":room,"members":["b","c"]}),
    )
    .unwrap();
    // The change waited too long and was dropped.
    net.queue.clear();
    net.offline.clear();
    net.send("c", &room, "hello b");
    assert_eq!(net.texts("b", &room), ["hello b"]);
    assert_eq!(
        net.conversation("b", &room)["members"],
        json!(["a", "b", "c"])
    );
}

#[test]
fn a_changed_key_stops_everything_until_its_exact_code_is_accepted() {
    let mut net = Net::new(&["a", "b"]);
    let before = net.person("a", "b")["safety_code"].clone();
    assert_eq!(before, net.person("b", "a")["safety_code"]);
    net.run(
        "a",
        json!({"operation":"verify","node":"b","safety_code":before}),
    )
    .unwrap();
    assert_eq!(net.person("a", "b")["verified"], true);
    net.run("b", json!({"operation":"reset_identity"})).unwrap();
    let person = net.person("a", "b");
    assert_eq!(
        (&person["chat"], &person["verified"]),
        (&json!("key_changed"), &json!(false))
    );
    let refused = net.run(
        "a",
        json!({"operation":"send","conversation":"pc:b","text":"x"}),
    );
    assert_eq!(code(refused.unwrap_err()), "key_changed");
    net.send("b", "pc:a", "it is really me");
    assert!(net.texts("a", "pc:b").is_empty(), "held, not shown");
    assert!(
        net.run(
            "a",
            json!({"operation":"accept_key","node":"b","safety_code":before})
        )
        .is_err(),
        "the old code"
    );
    let now = person["safety_code"].clone();
    net.run(
        "a",
        json!({"operation":"accept_key","node":"b","safety_code":now}),
    )
    .unwrap();
    net.settle();
    assert_eq!(net.texts("a", "pc:b"), ["it is really me"]);
    net.send("a", "pc:b", "good");
    assert_eq!(net.texts("b", "pc:a").last().unwrap(), "good");
}

/// A delivery as `from` would make it, for tests that bend the rules.
fn forge(net: &Net, from: &str, to: &str, conversation: Where, action: Action) -> Delivery {
    let ring = net.pcs[from].chat.ring().unwrap();
    let nonce = new_id();
    let id = keys::message_id(from, &nonce);
    let payload = Payload {
        v: 2,
        from: from.into(),
        nonce,
        network: NET.into(),
        recipients: vec![to.into()],
        sent_ms: net.now,
        sign_key: ring.sign_key().unwrap(),
        conversation,
        action,
    };
    let card = net.pcs[to].chat.card().unwrap();
    let envelope = keys::seal(&ring, &id, &payload, &[card]).unwrap();
    Delivery {
        schema_version: 2,
        id,
        from_node: from.into(),
        at_ms: net.now,
        body: envelope.body,
        key: envelope.keys[0].clone(),
    }
}

fn text(text: &str) -> Action {
    Action::Text {
        text: text.into(),
        reply_to: None,
        show: false,
        file: None,
        by_module: false,
    }
}

#[test]
fn replays_old_messages_and_other_coordinators_are_refused() {
    let net = Net::new(&["a", "b"]);
    let chat = &net.pcs["b"].chat;
    let delivery = forge(&net, "a", "b", Where::Direct {}, text("once"));
    assert!(chat.receive(&delivery, net.now, net.now).unwrap().is_some());
    assert!(
        chat.receive(&delivery, net.now, net.now).unwrap().is_none(),
        "replayed"
    );
    // Clearing the conversation does not let it back in.
    chat.store.clear("pc:a").unwrap();
    chat.receive(&delivery, net.now, net.now).unwrap();
    assert!(net.texts("b", "pc:a").is_empty());
    let late = forge(&net, "a", "b", Where::Direct {}, text("late"));
    chat.receive(&late, net.now, net.now + ACCEPT_MS + 1)
        .unwrap();
    assert!(net.texts("b", "pc:a").is_empty());
    // Seen ids are forgotten after nine days; a clock set back changes nothing.
    chat.maintain(net.now + 10 * 24 * 3600 * 1000).unwrap();
    chat.receive(&delivery, net.now, net.now).unwrap();
    assert!(net.texts("b", "pc:a").is_empty(), "clock moved back");
}

#[test]
fn a_member_cannot_forge_room_changes_or_write_from_outside() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["b"]);
    let nonce = net.nonce(&room);
    let place = |owner: &str, revision| Where::Room {
        nonce: nonce.clone(),
        owner: owner.into(),
        revision,
    };
    let change = Action::Room {
        name: "taken".into(),
        members: vec!["a".into(), "b".into(), "c".into()],
        module: None,
        answers: None,
    };
    let chat = &net.pcs["b"].chat;
    for owner in ["a", "c"] {
        let forged = forge(&net, "c", "b", place(owner, 9), change.clone());
        chat.receive(&forged, net.now, net.now).unwrap();
    }
    let outside = forge(&net, "c", "b", place("a", 1), text("from outside"));
    chat.receive(&outside, net.now, net.now).unwrap();
    assert_eq!(net.conversation("b", &room)["members"], json!(["a", "b"]));
    assert_eq!(net.conversation("b", &room)["name"], "Plans");
    assert!(net.texts("b", &room).is_empty());
}

#[test]
fn a_delete_that_overtakes_its_message_still_counts() {
    let net = Net::new(&["a", "b"]);
    let message = forge(&net, "a", "b", Where::Direct {}, text("oops"));
    let delete = Action::Delete {
        message: message.id.clone(),
    };
    let delete = forge(&net, "a", "b", Where::Direct {}, delete);
    let chat = &net.pcs["b"].chat;
    chat.receive(&delete, net.now, net.now).unwrap();
    assert!(chat.receive(&message, net.now, net.now).unwrap().is_none());
    assert!(net.texts("b", "pc:a").is_empty());
}

#[test]
fn an_old_card_is_not_taken_back() {
    let mut net = Net::new(&["a", "b"]);
    let old = net.people();
    net.now += keys::SEAL_KEY_LIFE_MS + 1;
    net.pcs["b"].chat.maintain(net.now).unwrap();
    net.settle();
    let chat = &net.pcs["a"].chat;
    chat.people(&old).unwrap();
    assert!(
        chat.contacts().unwrap()["b"].card.is_none(),
        "not the old key"
    );
    net.settle();
    net.send("a", "pc:b", "with the new key");
    assert_eq!(net.texts("b", "pc:a"), ["with the new key"]);
}

#[test]
fn what_the_screen_shows_is_the_owners_choice_and_twins_are_told_apart() {
    let mut net = Net::new(&["a", "b"]);
    let set = json!({"operation":"settings","changes":{"notices":"asked","show_text":false}});
    net.run("b", set).unwrap();
    net.send("a", "pc:b", "quiet");
    assert!(net.pcs["b"].shown.is_empty());
    net.run(
        "a",
        json!({"operation":"send","conversation":"pc:b","text":"look","show":true}),
    )
    .unwrap();
    assert_eq!(net.pcs["b"].shown.len(), 1);
    assert!(!net.pcs["b"].shown[0].with_text);
    let mut people = net.people();
    for person in &mut people {
        person.name = "Same".into();
    }
    let chat = &net.pcs["b"].chat;
    chat.people(&people).unwrap();
    assert_eq!(net.person("b", "a")["name"], "Same (a)");
}

#[test]
fn v1_history_moves_into_the_encrypted_store() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let storage = crate::chat::storage(&config).unwrap();
    let old = json!([
        {"schema_version":1,"id":new_id(),"at_ms":1,"from_node":"a","from_name":"Ann","text":"hi all"},
        {"schema_version":1,"id":new_id(),"at_ms":2,"from_node":"a","from_name":"Ann","to":"me","text":"psst"}]);
    storage
        .write("history.json", old.to_string().as_bytes())
        .unwrap();
    let chat = Chat::open(&config, "me", None, 10).unwrap();
    assert!(storage.read("history.json").unwrap().is_none());
    let direct = chat.messages("pc:a", None, 10).unwrap();
    assert_eq!(direct["messages"][0]["text"], "psst");
    assert_eq!(direct["messages"][0]["from_name"], "Ann");
    let sent = chat.execute(
        &Command::Send {
            conversation: "pc:a".into(),
            text: "x".into(),
            reply_to: None,
            show: false,
            client_id: None,
            file: None,
            file_name: None,
        },
        11,
    );
    assert_eq!(code(sent.unwrap_err()), "pair_again");
}

#[test]
fn days_to_keep_can_be_set_and_removed() {
    let read = |text| {
        serde_json::from_str::<SettingsChange>(text)
            .unwrap()
            .keep_days
    };
    assert_eq!(read("{}"), None);
    assert_eq!(read(r#"{"keep_days":null}"#), Some(0));
    assert_eq!(read(r#"{"keep_days":30}"#), Some(30));
}

#[test]
fn a_false_revision_does_not_stop_a_room() {
    let mut net = Net::new(&["a", "b", "c", "d"]);
    let room = net.room("a", &["b", "c"]);
    let place = Where::Room {
        nonce: net.nonce(&room),
        owner: "a".into(),
        revision: u64::MAX,
    };
    let id = room.trim_start_matches("room:");
    // From outside: the owner is asked, and b goes on writing meanwhile.
    net.offline.insert("a".into());
    let outside = forge(&net, "d", "b", place.clone(), text("x"));
    net.deliver("b", outside);
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, 0);
    net.offline.clear();
    net.settle();
    // From a member: b waits, but only for the owner's answer.
    net.offline.insert("a".into());
    let inside = forge(&net, "c", "b", place.clone(), text("x"));
    net.deliver("b", inside);
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, u64::MAX);
    net.offline.clear();
    net.settle();
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, 0);
    assert!(
        net.pcs["b"]
            .chat
            .load::<Vec<Held>>("held")
            .unwrap()
            .is_empty()
    );
    // The same PC saying it again changes nothing for a day.
    let again = forge(&net, "c", "b", place, text("x"));
    net.deliver("b", again);
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, 0);
    net.send("b", &room, "still here");
    assert_eq!(net.texts("a", &room), ["still here"]);
    // A true change still arrives.
    let command = json!({"operation":"room_set","conversation":room,"members":["b","c","d"]});
    net.run("a", command).unwrap();
    net.send("d", &room, "hello");
    assert_eq!(net.texts("b", &room), ["still here", "hello"]);
}

#[test]
fn an_unanswered_question_is_asked_again() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["b", "c"]);
    let place = Where::Room {
        nonce: net.nonce(&room),
        owner: "a".into(),
        revision: 9,
    };
    let claim = forge(&net, "c", "b", place, text("x"));
    net.offline.insert("a".into());
    net.deliver("b", claim);
    // The question is lost on the way.
    net.queue.clear();
    net.offline.clear();
    net.settle();
    let id = room.trim_start_matches("room:");
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, 9);
    net.now += ASK_MS + 1;
    net.pcs["b"].chat.maintain(net.now).unwrap();
    net.settle();
    assert_eq!(net.pcs["b"].chat.rooms().unwrap()[id].behind, 0);
}

#[test]
fn unknown_rooms_take_no_room() {
    let mut net = Net::new(&["a", "b", "c"]);
    let mut first = None;
    for _ in 0..60 {
        let place = Where::Room {
            nonce: new_id(),
            owner: "a".into(),
            revision: 1,
        };
        first.get_or_insert(place.clone());
        let phantom = forge(&net, "c", "b", place, text("x"));
        net.pcs["b"]
            .chat
            .receive(&phantom, net.now, net.now)
            .unwrap();
    }
    let chat = &net.pcs["b"].chat;
    assert!(chat.rooms().unwrap().is_empty());
    assert_eq!(chat.asked().unwrap().len(), MAX_ASKED_PER_SENDER);
    assert_eq!(chat.waiting().unwrap().len(), MAX_ASKED_PER_SENDER);
    // Joining and creating still work, and c cannot take a's room id first.
    let room = net.room("a", &["b"]);
    let Some(Where::Room { nonce, .. }) = first else {
        unreachable!()
    };
    assert_ne!(keys::room_id("a", &nonce), keys::room_id("c", &nonce));
    net.send("a", &room, "real");
    assert_eq!(net.texts("b", &room), ["real"]);
    net.room("b", &["a"]);
    // Everything about the phantoms goes in time.
    net.now += ACCEPT_MS + 1;
    let chat = &net.pcs["b"].chat;
    chat.maintain(net.now).unwrap();
    assert!(chat.asked().unwrap().is_empty());
}

#[test]
fn one_owner_cannot_fill_the_room_list() {
    let net = Net::new(&["a", "b", "c"]);
    let chat = &net.pcs["b"].chat;
    for _ in 0..MAX_ROOMS_PER_OWNER + 5 {
        let place = Where::Room {
            nonce: new_id(),
            owner: "c".into(),
            revision: 1,
        };
        let action = Action::Room {
            name: "spam".into(),
            members: vec!["b".into(), "c".into()],
            module: None,
            answers: None,
        };
        let forged = forge(&net, "c", "b", place, action);
        chat.receive(&forged, net.now, net.now).unwrap();
    }
    assert_eq!(chat.rooms().unwrap().len(), MAX_ROOMS_PER_OWNER);
}

#[test]
fn a_room_that_was_left_is_forgotten_with_its_messages() {
    let mut net = Net::new(&["a", "b"]);
    let room = net.room("a", &["b"]);
    net.send("a", &room, "hi");
    net.run("b", json!({"operation":"room_leave","conversation":room}))
        .unwrap();
    net.pcs["b"].chat.maintain(net.now).unwrap();
    assert_eq!(net.conversation("b", &room)["left"], true);
    net.run("b", json!({"operation":"clear","conversation":room}))
        .unwrap();
    net.pcs["b"].chat.maintain(net.now).unwrap();
    assert!(net.conversation("b", &room).is_null());
}

#[test]
fn a_message_that_could_not_be_stored_is_not_confirmed() {
    let net = Net::new(&["a", "b"]);
    let chat = &net.pcs["b"].chat;
    let delivery = forge(&net, "a", "b", Where::Direct {}, text("keep me"));
    let bad = forge(&net, "a", "b", Where::Direct {}, text(""));
    let reply = || SyncReply {
        people: net.people(),
        messages: vec![bad.clone(), delivery.clone()],
        more: false,
        waiting: BTreeMap::new(),
        refused: BTreeMap::new(),
    };
    chat.store.break_for_test(true);
    let (shown, stored, trouble) = chat.synced(&[], reply(), net.now).unwrap();
    assert!(shown.is_empty() && trouble.is_some());
    assert_eq!(stored.len(), 1, "a real refusal is confirmed");
    chat.store.break_for_test(false);
    let (shown, stored, trouble) = chat.synced(&[], reply(), net.now).unwrap();
    assert!(trouble.is_none());
    assert_eq!((shown.len(), stored.len()), (1, 2));
}

#[test]
fn a_replaced_key_is_never_offered_again() {
    let mut net = Net::new(&["a", "b"]);
    net.send("a", "pc:b", "one");
    let late = forge(&net, "a", "b", Where::Direct {}, text("under the old key"));
    let old_card = net.pcs["a"].chat.card().unwrap();
    net.run("a", json!({"operation":"reset_identity"})).unwrap();
    let code = net.run("b", json!({"operation":"state"})).unwrap()["people"][0]["safety_code"]
        .as_str()
        .unwrap()
        .to_owned();
    let accept = json!({"operation":"accept_key","node":"a","safety_code":code});
    net.run("b", accept).unwrap();
    net.deliver("b", late);
    let mut people = net.people();
    people.iter_mut().find(|p| p.node_id == "a").unwrap().card = old_card;
    net.pcs["b"].chat.people(&people).unwrap();
    let contacts = net.pcs["b"].chat.contacts().unwrap();
    assert!(contacts["a"].pending.is_none(), "nothing to accept");
    assert_eq!(net.texts("b", "pc:a"), ["one"]);
    net.settle();
    net.send("b", "pc:a", "to the new key");
    assert_eq!(net.texts("a", "pc:b").last().unwrap(), "to the new key");
}

#[test]
fn absurd_times_are_refused_without_overflow() {
    let net = Net::new(&["a", "b"]);
    let chat = &net.pcs["b"].chat;
    let mut delivery = forge(&net, "a", "b", Where::Direct {}, text("x"));
    delivery.at_ms = u64::MAX;
    chat.receive(&delivery, net.now, net.now).unwrap();
    let mut late = Net::new(&["a", "b"]);
    late.now = u64::MAX;
    let delivery = forge(&late, "a", "b", Where::Direct {}, text("y"));
    chat.receive(&delivery, net.now, net.now).unwrap();
    assert_eq!(net.texts("b", "pc:a"), ["x"]);
}

#[test]
fn a_message_nobody_can_get_is_not_called_delivered() {
    let mut net = Net::new(&["a", "b"]);
    net.offline.insert("b".into());
    let id = net.send("a", "pc:b", "too late");
    let chat = &net.pcs["a"].chat;
    let state = |chat: &Chat| chat.shown_message(&id).unwrap()["state"].clone();
    assert_eq!(state(chat), "waiting");
    let reply = SyncReply {
        people: net.people(),
        waiting: BTreeMap::from([(id.clone(), vec![])]),
        refused: BTreeMap::from([(id.clone(), vec!["b".into()])]),
        ..SyncReply::default()
    };
    chat.synced(std::slice::from_ref(&id), reply, net.now)
        .unwrap();
    assert_eq!(state(chat), "failed");
}

#[test]
fn a_message_to_a_pc_outside_the_room_asks_the_owner_once() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["c"]);
    let id = room.trim_start_matches("room:").to_owned();
    let place = Where::Room {
        nonce: net.nonce(&room),
        owner: "a".into(),
        revision: 1,
    };
    let question = |net: &Net| net.pcs["b"].chat.asked().unwrap()[&id].question.clone();
    let stray = forge(&net, "c", "b", place.clone(), text("x"));
    net.deliver("b", stray);
    let first = question(&net);
    let quiet = |net: &mut Net| {
        for _ in 0..5 {
            net.now += 1000;
            net.settle();
            assert_eq!(question(net), first);
            assert!(net.queue.is_empty());
        }
    };
    quiet(&mut net);
    let held = |net: &Net| net.pcs["b"].chat.load::<Vec<Held>>("held").unwrap().len();
    assert_eq!(held(&net), 0);
    // Doing it again asks nothing more that day.
    let again = forge(&net, "c", "b", place, text("y"));
    net.deliver("b", again);
    quiet(&mut net);
    // When the owner does add b, the room works as usual.
    let command = json!({"operation":"room_set","conversation":room,"members":["b","c"]});
    net.run("a", command).unwrap();
    net.send("c", &room, "welcome");
    assert_eq!(net.texts("b", &room), ["welcome"]);
    assert_eq!(held(&net), 0);
}

#[test]
fn a_late_message_after_removal_asks_nothing_again() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["b", "c"]);
    let id = room.trim_start_matches("room:").to_owned();
    let place = |net: &Net, revision| Where::Room {
        nonce: net.nonce(&room),
        owner: "a".into(),
        revision,
    };
    let command = json!({"operation":"room_set","conversation":room,"members":["c"]});
    net.run("a", command).unwrap();
    // b is out at revision 2; c claims a third.
    let stray = forge(&net, "c", "b", place(&net, 3), text("x"));
    net.deliver("b", stray);
    let first = net.pcs["b"].chat.asked().unwrap()[&id].question.clone();
    for _ in 0..5 {
        net.now += 1000;
        net.settle();
        let asked = net.pcs["b"].chat.asked().unwrap();
        assert_eq!(asked[&id].question, first);
        assert!(net.queue.is_empty());
    }
}

fn upload(pc: &Chat, content: &[u8], now: u64) -> String {
    let mut incoming = pc.kept().unwrap().start(content.len() as u64).unwrap();
    incoming.write(content).unwrap();
    pc.uploaded(incoming.finish().unwrap(), now)
}

fn send_file(conversation: &str, text: &str, file: &str) -> Command {
    Command::Send {
        conversation: conversation.into(),
        text: text.into(),
        reply_to: None,
        show: true,
        client_id: None,
        file: Some(file.into()),
        file_name: Some("..\\plan: v2.txt".into()),
    }
}

#[test]
fn a_file_goes_only_to_those_it_was_sent_to_until_it_is_deleted() {
    let mut net = Net::new(&["a", "b", "c"]);
    let content = vec![7; 300_000];
    let id = upload(&net.pcs["a"].chat, &content, net.now);
    // A send that fails leaves the upload for another try.
    let command = send_file("pc:nobody", "", &id);
    assert!(net.pcs["a"].chat.execute(&command, net.now).is_err());
    let command = send_file("pc:b", "", &id);
    let sent = net.pcs["a"].chat.execute(&command, net.now).unwrap().0;
    assert!(
        net.pcs["a"].chat.execute(&command, net.now).is_err(),
        "once"
    );
    let message = sent["message"]["id"].as_str().unwrap().to_owned();
    assert_eq!(sent["message"]["file"]["state"], "sent");
    net.settle();
    assert!(!net.seen.contains("plan"), "the coordinator sees no name");
    let (a, b) = (&net.pcs["a"].chat, &net.pcs["b"].chat);
    let notice = b.text(&message).unwrap().unwrap();
    assert_eq!(notice, "Sent a file: .._plan_ v2.txt");
    let file =
        |pc: &Chat, with: &str| pc.messages(with, None, 10).unwrap()["messages"][0]["file"].clone();
    assert_eq!(
        file(b, "pc:a"),
        json!({"name":".._plan_ v2.txt","bytes":300_000,"state":"offered"})
    );

    let target = tempfile::tempdir().unwrap();
    let folder = |folder: Option<&str>| {
        serde_json::from_value(json!({"operation":"settings","changes":{"files_to":folder}}))
            .unwrap()
    };
    assert!(b.execute(&folder(Some("somewhere")), net.now).is_err());
    let set = folder(Some(target.path().to_str().unwrap()));
    b.execute(&set, net.now).unwrap();
    let save = Command::FileSave {
        message: message.clone(),
    };
    assert!(a.execute(&save, net.now).is_err(), "its own file");
    let reply = b.execute(&save, net.now).unwrap().0;
    assert_eq!(reply["message"]["file"]["state"], "saving");
    assert!(b.execute(&save, net.now).is_err(), "already");
    let first = b.saving(&message).unwrap();
    let cancel = Command::FileCancel {
        message: message.clone(),
    };
    b.execute(&cancel, net.now).unwrap();
    assert_eq!(b.saving(&message), None);
    b.execute(&save, net.now).unwrap();
    assert_ne!(b.saving(&message), Some(first), "another download");
    let download = b.download(&message, net.now).unwrap();
    let mut saving = super::super::files::Saving::start(&download.folder, &download.info).unwrap();
    while saving.next < download.info.pieces() {
        let piece = a.piece("b", &id, saving.next, net.now).unwrap().unwrap();
        saving.write(&piece).unwrap();
    }
    let path = saving.finish().unwrap();
    b.saved(&message, &path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), content);
    assert_eq!(file(b, "pc:a")["state"], "saved");
    assert_eq!(file(b, "pc:a")["path"], path.display().to_string());
    b.execute(&folder(None), net.now).unwrap();

    // Nobody else, not after its time, and not to a PC that was replaced.
    assert!(a.piece("c", &id, 0, net.now).unwrap().is_none());
    let late = net.now + MAX_WAIT_MS + 1;
    assert!(a.piece("b", &id, 0, late).unwrap().is_none());
    assert!(b.download(&message, late).is_err());
    net.pcs.remove("b");
    net.join("b");
    net.settle();
    let a = &net.pcs["a"].chat;
    assert!(a.piece("b", &id, 0, net.now).is_err(), "another key");

    let delete = Command::Delete { message };
    a.execute(&delete, net.now).unwrap();
    assert_eq!(a.kept().unwrap().used(), 0);
}

#[test]
fn files_never_sent_are_dropped_after_an_hour() {
    let net = Net::new(&["a", "b"]);
    let a = &net.pcs["a"].chat;
    let id = upload(a, b"draft", net.now);
    a.maintain(net.now + UPLOAD_MS).unwrap();
    assert!(a.kept().unwrap().has(&id));
    a.maintain(net.now + UPLOAD_MS + 1).unwrap();
    assert!(!a.kept().unwrap().has(&id));
    let late = a.execute(&send_file("everyone", "", &id), net.now);
    assert!(late.unwrap_err().to_string().contains("add it again"));
    for _ in 0..MAX_UPLOADS {
        upload(a, b"draft", net.now);
    }
    assert!(a.kept().is_err());
}

#[test]
fn a_crash_leaves_no_half_saved_file() {
    let (home, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let config = home.path().join("config.json");
    let open = || Chat::open(&config, "me", Some(NET.into()), 10).unwrap();
    let (part, other) = (target.path().join("a.part"), target.path().join("b.part"));
    let chat = open();
    for path in [&part, &other] {
        std::fs::write(path, "half").unwrap();
    }
    chat.part_started(&part).unwrap();
    drop(chat);
    open();
    assert!(!part.exists() && other.exists(), "only its own");
}

#[test]
fn a_modules_group_stays_out_of_node_chat() {
    let mut net = Net::new(&["a", "b", "c"]);
    let ask = |net: &mut Net, pc: &str, module: &str, call: &str, params: Value| {
        net.now += 1000;
        let ask = serde_json::from_value(json!({"call":call,"params":params})).unwrap();
        let done = net.pcs[pc].chat.group(module, ask, net.now);
        net.settle();
        done.map(|(value, _)| value)
    };
    let said = |net: &mut Net, pc: &str, group: &Value| -> Vec<(String, bool)> {
        let read = json!({"group":group,"limit":50});
        let found = ask(net, pc, "some.one", "group.read", read).unwrap();
        let messages = found["messages"].as_array().unwrap().iter();
        messages
            .filter(|m| m["kind"] == "text")
            .map(|m| (m["text"].as_str().unwrap().into(), m["by_module"] == true))
            .collect()
    };
    let make = json!({"name":"Friends","members":["b"]});
    let group = ask(&mut net, "a", "some.one", "group.make", make).unwrap()["group"].clone();
    let hello = json!({"group":group,"text":"hello","by_person":true});
    ask(&mut net, "b", "some.one", "group.say", hello).unwrap();
    let answer = json!({"group":group,"text":"hi there"});
    ask(&mut net, "a", "some.one", "group.say", answer.clone()).unwrap();
    let both = vec![("hello".to_owned(), false), ("hi there".to_owned(), true)];
    assert_eq!(said(&mut net, "a", &group), both);
    assert_eq!(said(&mut net, "b", &group), both);
    // Only where the group was made does the module speak.
    assert!(ask(&mut net, "b", "some.one", "group.say", answer).is_err());
    // Node chat and other modules know nothing of it.
    for pc in ["a", "b"] {
        let id = group.as_str().unwrap();
        assert_eq!(net.conversation(pc, id), Value::Null);
        assert!(net.pcs[pc].shown.is_empty());
        let other = ask(&mut net, pc, "some.two", "group.list", json!({})).unwrap();
        assert_eq!(other["groups"], json!([]));
        let read = json!({"group":group,"limit":5});
        assert!(ask(&mut net, pc, "some.two", "group.read", read).is_err());
    }
    // Added: from now on. Removed: nothing more.
    let set = |members: Value| json!({"group":group,"members":members});
    let add = set(json!(["b", "c"]));
    assert!(ask(&mut net, "b", "some.one", "group.set", add.clone()).is_err());
    ask(&mut net, "a", "some.one", "group.set", add).unwrap();
    assert!(said(&mut net, "c", &group).is_empty());
    ask(&mut net, "a", "some.one", "group.set", set(json!(["c"]))).unwrap();
    let later = json!({"group":group,"text":"later","by_person":true});
    ask(&mut net, "a", "some.one", "group.say", later).unwrap();
    assert_eq!(said(&mut net, "b", &group), both);
    assert_eq!(said(&mut net, "c", &group), [("later".to_owned(), false)]);
    let list = ask(&mut net, "b", "some.one", "group.list", json!({})).unwrap();
    assert_eq!(list["groups"][0]["left"], true);
}

#[test]
fn a_member_cannot_speak_as_the_module() {
    let mut net = Net::new(&["a", "b", "c"]);
    let room = net.room("a", &["b", "c"]);
    let place = Where::Room {
        nonce: net.nonce(&room),
        owner: "a".into(),
        revision: 1,
    };
    let Action::Text { text, .. } = text("I am the module") else {
        unreachable!()
    };
    let action = Action::Text {
        text,
        reply_to: None,
        show: false,
        file: None,
        by_module: true,
    };
    for from in ["b", "a"] {
        let forged = forge(&net, from, "c", place.clone(), action.clone());
        let chat = &net.pcs["c"].chat;
        assert!(chat.receive(&forged, net.now, net.now).unwrap().is_none());
    }
    assert!(net.texts("c", &room).is_empty());
}
