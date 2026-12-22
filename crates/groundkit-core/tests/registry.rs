//! Conflict checks at registration (CUS-10): the error names both plugins.

use groundkit_core::testing::{empty_dictionary, FakeGds};
use groundkit_core::*;
use std::sync::Arc;

struct NullDecoder(PacketMatch);

impl Decoder for NullDecoder {
    fn matches(&self) -> PacketMatch {
        self.0.clone()
    }
    fn decode(&self, _: &[u8], _: &PacketMeta, _: &Dictionary) -> Result<Vec<NewRecord>, DecodeError> {
        Ok(vec![NewRecord::new("t.kind", serde_json::json!({"rule": format!("{:?}", self.0)}))])
    }
}

struct Sub(&'static str);

impl Subcommand for Sub {
    fn command(&self) -> clap::Command {
        clap::Command::new(self.0)
    }
    fn run(&self, _: &clap::ArgMatches, _: &CliEnv) -> Result<std::process::ExitCode> {
        Ok(std::process::ExitCode::SUCCESS)
    }
}

const FILES: &[(&str, &[u8])] = &[];

type Register = fn(&mut Registry) -> Result<()>;

/// A plugin that registers whatever the test gives it.
struct P(&'static str, Register);

impl Plugin for P {
    fn manifest(&self) -> Manifest {
        let option = |name| OptionSpec { name, help: "", default: None, secret: false };
        let options = match self.0 {
            "read" => vec![option("only")],
            "no" => vec![option("app")],
            name if name.starts_with("opt") => vec![option("shared-option")],
            _ => vec![],
        };
        Manifest { name: self.0, version: "1", options, ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        (self.1)(reg)
    }
}

fn rule(packet_type: Option<u32>, meta: &[(&'static str, u64)]) -> PacketMatch {
    PacketMatch {
        packet_type: packet_type.map(PacketType),
        meta: meta.iter().map(|(k, v)| (k.to_string(), MetaValue::U64(*v))).collect(),
    }
}

fn decoder(rule: PacketMatch) -> groundkit_core::DecoderFactory {
    Arc::new(move |_| Ok(Box::new(NullDecoder(rule.clone()))))
}

fn conflict(first: P, second: P) -> String {
    let mut reg = Registry::new();
    reg.register(&first).unwrap();
    match reg.register(&second) {
        Err(Error::Conflict(message)) => message,
        other => panic!("expected a conflict, got {:?}", other.err()),
    }
}

#[test]
fn duplicate_registrations_fail_naming_both_plugins() {
    let nothing: Register = |_| Ok(());
    let cases: [(&str, Register); 8] = [
        ("record kind \"t.kind\"", |r| r.add_kind(KindSpec::new("t.kind", ""))),
        ("route prefix \"things\"", |r| r.add_routes(Routes { prefix: "things", router: axum::Router::new() })),
        ("tab \"things\"", |r| {
            r.add_tab(UiBundle { tab_id: "things", title: None, order: 0, module: "m.js", files: FILES })
        }),
        ("subcommand \"thing\"", |r| r.add_subcommand(Arc::new(Sub("thing")))),
        ("framing layer \"l\"", |r| r.add_framing_layer("l", Arc::new(|_, _| Ok(Arc::new(testing::LengthFraming))))),
        ("framing profile \"p\"", |r| r.add_framing_profile("p", &[])),
        ("storage \"s\"", |r| r.add_storage("s", Arc::new(groundkit_core::MemoryStorage::default()))),
        ("request kind \"t.request\"", |r| {
            r.add_encoder("t.request", Arc::new(|_| Err(Error::Invalid("unused".into()))))
        }),
    ];
    for (what, register) in cases {
        let message = conflict(P("first", register), P("second", register));
        assert!(message.contains(what), "{message}");
        assert!(message.contains("plugin \"first\" and plugin \"second\""), "{message}");
    }
    // The core's own kinds are protected the same way.
    let core_kind: Register = |r| r.add_kind(KindSpec::new("gds.plugin_fault", ""));
    let message = conflict(P("first", nothing), P("second", core_kind));
    assert!(message.contains("plugin \"core\" and plugin \"second\""), "{message}");
    assert!(conflict(P("same", nothing), P("same", nothing)).starts_with("plugin \"same\""));
    // Options carry the plugin's name, so two plugins may use one option name; the
    // core's own arguments and subcommands are claimed for "core".
    let mut reg = Registry::new();
    reg.register(&P("opt-a", nothing)).unwrap();
    reg.register(&P("opt-b", nothing)).unwrap();
    let message = conflict(P("first", nothing), P("read", nothing));
    assert!(message.starts_with("argument \"read-only\""), "{message}");
    assert!(message.contains("plugin \"core\" and plugin \"read\""), "{message}");
    // So are the arguments of `run` and `check`.
    let message = conflict(P("first", nothing), P("no", nothing));
    assert_eq!(message, "argument \"no-app\" is registered by both plugin \"core\" and plugin \"no\"");
    let run: Register = |r| r.add_subcommand(Arc::new(Sub("run")));
    assert!(conflict(P("first", nothing), P("second", run)).contains("plugin \"core\" and plugin \"second\""));
    // `help` is the command line's own, and `skill` the binary's: neither reaches the parser twice.
    let help: Register = |r| r.add_subcommand(Arc::new(Sub("help")));
    let skill: Register = |r| r.add_subcommand(Arc::new(Sub("skill")));
    for (name, register) in [("help", help), ("skill", skill)] {
        let message = conflict(P("first", nothing), P("second", register));
        assert!(message.contains(&format!("subcommand \"{name}\" is registered by both plugin \"core\"")), "{message}");
    }

    // Decoders are built from the configuration, so their rules are checked then.
    let decoder: Register = |r| r.add_decoder(decoder(rule(Some(2), &[])));
    let mut reg = Registry::new();
    reg.register(&P("first", decoder)).unwrap();
    reg.register(&P("second", decoder)).unwrap();
    let message = reg.build_decoders(&Config::default()).err().unwrap().to_string();
    assert!(message.contains("decoder match rule"), "{message}");
    assert!(message.contains("plugin \"first\" and plugin \"second\""), "{message}");
}

#[test]
fn decoder_rules_conflict_only_when_equally_specific_and_overlapping() {
    let add = |rules: &[PacketMatch]| {
        let mut reg = Registry::new();
        rules.iter().try_for_each(|r| reg.add_decoder(decoder(r.clone()))).unwrap();
        reg.build_decoders(&Config::default())
    };
    // Different packet types, or different values of one metadata key, never overlap.
    assert!(add(&[rule(Some(1), &[]), rule(Some(2), &[])]).is_ok());
    assert!(add(&[rule(None, &[("apid", 1)]), rule(None, &[("apid", 2)])]).is_ok());
    // A metadata rule takes precedence over a packet type alone.
    assert!(add(&[rule(Some(1), &[]), rule(Some(1), &[("apid", 1)]), rule(None, &[])]).is_ok());
    // Same precedence and one packet can match both.
    assert!(add(&[rule(None, &[("apid", 1)]), rule(None, &[("vcid", 1)])]).is_err());
    assert!(add(&[rule(Some(1), &[("apid", 1)]), rule(Some(1), &[("apid", 1)])]).is_err());
}

#[test]
fn override_decoder_replaces_the_decoder_with_the_same_rule() {
    let mut reg = Registry::new();
    reg.add_decoder(decoder(rule(Some(1), &[]))).unwrap();
    reg.override_decoder(Arc::new(NullDecoder(rule(Some(1), &[]))));
    assert_eq!(reg.build_decoders(&Config::default()).unwrap().len(), 1);
    reg.override_decoder(Arc::new(NullDecoder(rule(Some(3), &[]))));
    let message = reg.build_decoders(&Config::default()).err().unwrap().to_string();
    assert!(message.contains("override_decoder"), "{message}");
}

#[tokio::test]
async fn the_most_specific_rule_receives_the_packet() {
    let register: Register = |r| {
        r.add_kind(KindSpec::new("t.kind", ""))?;
        r.add_decoder(decoder(rule(None, &[])))?;
        r.add_decoder(decoder(rule(Some(1), &[])))
    };
    let gds = FakeGds::start(&[&P("p", register)], empty_dictionary()).await.unwrap();
    gds.receive(&[0, 1]).await;
    gds.receive(&[0, 2]).await;
    let records = gds.records(&["t.kind"]).await;
    assert!(records[0].body["rule"].as_str().unwrap().contains("Some(PacketType(1))"));
    assert!(records[1].body["rule"].as_str().unwrap().contains("packet_type: None"));
}

#[test]
fn missing_requirements_fail_the_check() {
    struct Needy;
    impl Plugin for Needy {
        fn manifest(&self) -> Manifest {
            Manifest { name: "needy", version: "1", requires_kinds: vec!["x.absent"], ..Default::default() }
        }
        fn register(&self, reg: &mut Registry) -> Result<()> {
            reg.add_framing_profile("broken", &["absent-layer"])
        }
    }
    let mut reg = Registry::new();
    reg.register(&Needy).unwrap();
    assert!(reg.check().unwrap_err().to_string().contains("x.absent"));
}

#[test]
fn a_plugin_that_requires_routes_nobody_registers_fails_the_check() {
    struct Needy;
    impl Plugin for Needy {
        fn manifest(&self) -> Manifest {
            Manifest { name: "needy", version: "1", requires_routes: vec!["absent"], ..Default::default() }
        }
        fn register(&self, _: &mut Registry) -> Result<()> {
            Ok(())
        }
    }
    struct Provider;
    impl Plugin for Provider {
        fn manifest(&self) -> Manifest {
            Manifest { name: "provider", version: "1", ..Default::default() }
        }
        fn register(&self, reg: &mut Registry) -> Result<()> {
            reg.add_routes(Routes { prefix: "absent", router: axum::Router::new() })
        }
    }
    let mut reg = Registry::new();
    reg.register(&Needy).unwrap();
    let error = reg.check().unwrap_err().to_string();
    assert_eq!(error, "configuration: plugin \"needy\" requires the routes \"absent\", which no plugin registers");
    // Registered after the plugin that needs them: the order of registration does not matter.
    reg.register(&Provider).unwrap();
    reg.check().unwrap();
}

/// A plugin that asks for one route prefix and one record kind.
struct Asks(&'static str, &'static str);

impl Plugin for Asks {
    fn manifest(&self) -> Manifest {
        Manifest { name: "p", version: "1", ..Default::default() }
    }
    fn register(&self, reg: &mut Registry) -> Result<()> {
        reg.add_kind(KindSpec::new(self.1, ""))?;
        reg.add_routes(Routes { prefix: self.0, router: axum::Router::new() })
    }
}

#[test]
fn a_plugin_takes_neither_a_route_of_the_core_nor_a_prefix_that_is_not_one_segment() {
    let routes = |prefix| Registry::new().register(&Asks(prefix, "t.kind")).map_err(|e| e.to_string());
    for prefix in groundkit_core::CORE_ROUTES {
        let refused = routes(prefix).unwrap_err();
        assert!(refused.contains("plugin \"core\" and plugin \"p\""), "{refused}");
    }
    for prefix in ["", "a/b", "/a", "A", "a b", "{id}"] {
        let refused = routes(prefix).unwrap_err();
        assert!(refused.contains("not one path segment"), "{prefix}: {refused}");
    }
    assert_eq!(routes("data-products2"), Ok(()));
}

#[test]
fn a_plugin_declares_no_kind_in_the_namespaces_of_the_core() {
    for kind in ["gds.mine", "raw.mine"] {
        let refused = Registry::new().register(&Asks("things", kind)).unwrap_err().to_string();
        assert!(refused.contains("namespace") && refused.contains("\"p\""), "{refused}");
    }
}

#[test]
fn query_parameters_are_declared_once_for_a_route_of_the_plugin_that_declares_them() {
    use axum::http::Method;
    struct Declares(fn(&mut Registry) -> Result<()>);
    impl Plugin for Declares {
        fn manifest(&self) -> Manifest {
            Manifest { name: "p", version: "1", ..Default::default() }
        }
        fn register(&self, reg: &mut Registry) -> Result<()> {
            reg.add_routes(Routes { prefix: "things", router: axum::Router::new() })?;
            (self.0)(reg)
        }
    }
    let declared = |declare| {
        let mut reg = Registry::new();
        reg.register(&Declares(declare)).map(|()| reg.queries).map_err(|e| e.to_string())
    };
    assert_eq!(
        declared(|reg| {
            reg.add_query(Method::GET, "/things", &["a"])?;
            reg.add_query(Method::POST, "/things/", &[])?;
            reg.add_query(Method::GET, "/things/{id}", &["a", "b"])
        }),
        Ok(vec![
            (Method::GET, "/things".to_string(), vec!["a"]),
            (Method::POST, "/things".to_string(), vec![]),
            (Method::GET, "/things/{id}".to_string(), vec!["a", "b"]),
        ])
    );
    for path in ["/records", "/other/x", "things", ""] {
        let refused = match path {
            "/records" => declared(|reg| reg.add_query(Method::GET, "/records", &["a"])),
            "/other/x" => declared(|reg| reg.add_query(Method::GET, "/other/x", &["a"])),
            "things" => declared(|reg| reg.add_query(Method::GET, "things", &["a"])),
            _ => declared(|reg| reg.add_query(Method::GET, "", &["a"])),
        };
        let refused = refused.unwrap_err();
        assert!(refused.contains("plugin \"p\" registered no routes under"), "{path}: {refused}");
    }
    let twice = declared(|reg| {
        reg.add_query(Method::GET, "/things/x", &["a"])?;
        reg.add_query(Method::GET, "/things/x/", &["b"])
    });
    assert_eq!(twice.unwrap_err(), "configuration: query parameters of GET /things/x are declared twice");
}
