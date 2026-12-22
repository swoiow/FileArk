use super::*;

const NOTEPAD: &str = r#"<Package xmlns:desktop4="a" xmlns:desktop5="b"><Applications><Application>
<Extensions><desktop4:Extension Category="windows.fileExplorerContextMenus">
  <desktop4:FileExplorerContextMenus>
    <desktop4:ItemType Type="*">
      <desktop4:Verb Id="OpenInNotepad" Clsid="CA6CC9F1-867A-481E-951E-A28C5E4F01EA" />
    </desktop4:ItemType>
    <desktop5:ItemType Type="Directory">
      <desktop5:Verb Id="OpenInNotepad" Clsid="{ca6cc9f1-867a-481e-951e-a28c5e4f01ea}" />
    </desktop5:ItemType>
  </desktop4:FileExplorerContextMenus>
</desktop4:Extension></Extensions></Application></Applications></Package>"#;

fn parse(xml: &str) -> Vec<Registration> {
    let mut v = Vec::new();
    parse_manifest(xml, &mut v);
    v
}

#[test]
fn mixed_namespaces_dedupe_by_clsid() {
    let v = parse(NOTEPAD);
    assert_eq!(v.len(), 1);
    assert_eq!(
        v[0].clsid,
        GUID::try_from("CA6CC9F1-867A-481E-951E-A28C5E4F01EA").unwrap()
    );
    assert_eq!(v[0].types, ["*", "directory"]);
}

#[test]
fn background_and_extension_types_lowercase() {
    let xml = r#"<desktop4:FileExplorerContextMenus><desktop4:ItemType Type="Directory\Background">
        <desktop4:Verb Id="a" Clsid="9f156763-7844-4dc4-b2b1-901f640f5155"/></desktop4:ItemType>
        <desktop4:ItemType Type=".PY"><desktop4:Verb Id="b" Clsid="C7E29CB0-9691-4DE8-B72B-6719DDC0B4A1"/>
        </desktop4:ItemType></desktop4:FileExplorerContextMenus>"#;
    let v = parse(xml);
    assert_eq!(v.len(), 2);
    assert_eq!(v[0].types, ["directory\\background"]);
    assert_eq!(v[1].types, [".py"]);
}

#[test]
fn manifest_without_context_menus_is_empty() {
    assert!(
        parse(r#"<Package><Applications><Application Id="x"/></Applications></Package>"#)
            .is_empty()
    );
}

#[test]
fn targets_match_their_types() {
    let reg = |t: &[&str]| Registration {
        clsid: GUID::zeroed(),
        types: t.iter().map(|s| s.to_string()).collect(),
    };
    let star = reg(&["*"]);
    assert!(
        star.matches(&Target::File(".md".into())) && star.matches(&Target::File(String::new()))
    );
    assert!(!star.matches(&Target::Folder) && !star.matches(&Target::Background));
    let dir = reg(&["directory", "directory\\background"]);
    assert!(
        dir.matches(&Target::Folder)
            && dir.matches(&Target::Background)
            && !dir.matches(&Target::File(".md".into()))
    );
    let py = reg(&[".py"]);
    assert!(py.matches(&Target::File(".py".into())) && !py.matches(&Target::File(".pyw".into())));
    assert!(!reg(&["directory"]).matches(&Target::Background));
}

#[test]
fn closing_tag_ends_the_type_and_equals_may_have_spaces() {
    let xml = r#"<a:ItemType Type = "x"><a:Verb Clsid = "9f156763-7844-4dc4-b2b1-901f640f5155"/></a:ItemType>
        <a:Verb Clsid="C7E29CB0-9691-4DE8-B72B-6719DDC0B4A1"/>"#;
    let v = parse(xml);
    assert_eq!(v.len(), 1, "a Verb after </ItemType> has no type");
    assert_eq!(v[0].types, ["x"]);
}

#[test]
fn shell_listed_handlers_are_not_asked_again() {
    let reg = |c: &str| Registration {
        clsid: GUID::try_from(c).unwrap(),
        types: vec!["directory".into()],
    };
    let regs = [
        reg("9F156763-7844-4DC4-B2B1-901F640F5155"),
        reg("D28D30E7-17F3-41D9-93F0-9BAE6DC4884B"),
    ];
    let left = to_query(
        &regs,
        &["open".into(), "{9f156763-7844-4dc4-b2b1-901f640f5155}".into()],
    );
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].clsid, regs[1].clsid);
    assert!(
        to_query(
            &regs,
            &[
                "{9F156763-7844-4DC4-B2B1-901F640F5155}".into(),
                "{D28D30E7-17F3-41D9-93F0-9BAE6DC4884B}".into()
            ]
        )
        .is_empty()
    );
}
