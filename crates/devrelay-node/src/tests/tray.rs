use super::*;

#[test]

fn command_line_roundtrip_and_validation() {

    let exe = Path::new(r"C:\Program Files\MCStudio\mcdk_stdio_bridge.exe");

    let args = vec!["--mode".to_owned(), "fast test".to_owned(), r#"a"b"#.to_owned()];

    let formatted = format_command_line(exe, &args);

    let (parsed_exe, parsed_args) = parse_command_line(&formatted).unwrap();

    assert_eq!(parsed_exe, exe);

    assert_eq!(parsed_args, args);

    assert!(parse_command_line("").is_err());

    assert!(parse_command_line("relative\\bridge.exe").is_err());

    assert!(parse_command_line(r#""C:\Tools\unclosed.exe"#).is_err());
}

#[tokio::test]

async fn hidden_flyout_visual_mcp_cards_and_settings_roundtrip() {

    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;

    let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    std::fs::create_dir_all(&home).unwrap();

    {

        let node = Arc::new(Node::new(home.clone(), relay_core::new_id()).unwrap());

        let mut panel = Panel {
            node:         &node,
            view:         Form::new("DevRelay test").unwrap(),
            settings:     Config::load(&home).unwrap(),
            tab:          Tab::Live,
            display_addr: "127.0.0.1:43170".into(),
            copy_addr:    "127.0.0.1:43170".into(),
            peers:        vec![],
            projects:     vec![],
            probes:       BTreeMap::new(),
            draft:        None,
            copied:       None,
            runtime:      Handle::current(),
            events:       mpsc::channel().0,
        };

        panel.populate();

        panel.refresh();

        assert!(!panel.view.visible());

        unsafe {

            let mut win_rc = windows_sys::Win32::Foundation::RECT::default();

            assert_ne!(
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(panel.view.hwnd(), &mut win_rc),
                0
            );

            let work = Form::primary_work_area();

            let margin = panel.view.margin();

            assert_eq!(
                win_rc.right,
                (work.right - margin).max(work.left + (win_rc.right - win_rc.left))
            );

            assert_eq!(
                win_rc.bottom,
                (work.bottom - margin).max(work.top + (win_rc.bottom - win_rc.top))
            );

            assert_eq!(
                windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                    panel.view.hwnd(),
                    windows_sys::Win32::UI::WindowsAndMessaging::WM_NCHITTEST,
                    0,
                    0,
                ),
                windows_sys::Win32::UI::WindowsAndMessaging::HTCLIENT as isize
            );
        }

        assert!(!panel.settings.node.autostart);

        // 1. Switch to MCP tab, start creating and cancel -> nothing persisted
        panel.handle_hit(Hit::SwitchTab(Tab::Mcp)).unwrap();

        panel.handle_hit(Hit::NewMcp).unwrap();

        assert!(panel.draft.as_ref().is_some_and(|d| d.is_new));

        panel.handle_hit(Hit::CancelMcp).unwrap();

        assert!(panel.draft.is_none());

        assert!(Config::load(&home).unwrap().mcp.is_empty());

        // 2. Create stdio MCP card with combined command + args
        panel.handle_hit(Hit::NewMcp).unwrap();

        panel.view.mcp_name.set_text("mcdk");

        panel
            .view
            .mcp_cmd
            .set_text(r#""C:\Program Files\Tools\mcdk_stdio_bridge.exe" --flag 1"#);

        panel.handle_hit(Hit::SaveMcp).unwrap();

        assert!(panel.draft.is_none());

        // 3. Create HTTP MCP card with device scope via custom scope menu
        panel.handle_hit(Hit::NewMcp).unwrap();

        panel.view.mcp_name.set_text("ugcaskq");

        panel.handle_hit(Hit::ToggleScopeMenu).unwrap();

        panel.handle_hit(Hit::PickScope("device")).unwrap();

        panel.handle_hit(Hit::PickTransport("streamable_http")).unwrap();

        panel.view.mcp_cmd.set_text("http://127.0.0.1:12463/mcp");

        panel.handle_hit(Hit::SaveMcp).unwrap();

        assert!(panel.draft.is_none());

        let saved = Config::load(&home).unwrap();

        assert_eq!(saved.mcp.len(), 2);

        assert_eq!(saved.mcp[0].name, "mcdk");

        assert_eq!(
            saved.mcp[0].command.as_deref(),
            Some(Path::new(r"C:\Program Files\Tools\mcdk_stdio_bridge.exe"))
        );

        assert_eq!(saved.mcp[0].args, vec!["--flag", "1"]);

        assert_eq!(saved.mcp[1].name, "ugcaskq");

        assert_eq!(saved.mcp[1].scope.as_deref(), Some("device"));

        assert_eq!(saved.mcp[1].url.as_deref(), Some("http://127.0.0.1:12463/mcp"));

        // 4. Duplicate name validation surfaces inline error without clobbering config
        panel.handle_hit(Hit::NewMcp).unwrap();

        panel.view.mcp_name.set_text("mcdk");

        panel.view.mcp_cmd.set_text(r"C:\Tools\other.exe");

        panel.handle_hit(Hit::SaveMcp).unwrap();

        assert!(panel.draft.as_ref().is_some_and(|d| d.error.is_some()));

        assert_eq!(Config::load(&home).unwrap().mcp.len(), 2);

        panel.handle_escape();

        assert!(panel.draft.is_none());

        for field in [controls::InputField::McpName, controls::InputField::McpTarget] {

            panel.handle_hit(Hit::EditMcp(1)).unwrap();

            panel.handle_hit(Hit::FocusInput(field)).unwrap();

            let focused = unsafe {

                GetFocus()
            };

            assert!(!focused.is_null() && focused != panel.view.hwnd());

            panel.view.mcp_name.set_text("discard");

            panel.view.mcp_cmd.set_text("http://127.0.0.1:12463/discard");

            panel.refresh();

            panel.handle_hit(Hit::CancelMcp).unwrap();

            assert!(panel.draft.is_none());

            assert_ne!(
                unsafe {

                    GetFocus()
                },
                focused
            );

            assert_eq!(Config::load(&home).unwrap().mcp, saved.mcp);

            panel.handle_hit(Hit::EditMcp(1)).unwrap();

            assert_eq!(panel.view.mcp_name.value(), "ugcaskq");

            assert_eq!(panel.view.mcp_cmd.value(), "http://127.0.0.1:12463/mcp");

            panel.handle_escape();
        }

        // 5. Edit existing MCP card and delete second MCP card
        panel.handle_hit(Hit::EditMcp(0)).unwrap();

        assert!(panel.draft.as_ref().is_some_and(|d| !d.is_new && d.index == Some(0)));

        panel.handle_hit(Hit::DeleteMcp(1)).unwrap();

        assert_eq!(Config::load(&home).unwrap().mcp.len(), 1);

        // 6. Access tab: pairing toggle, port update, discovery switch
        panel.handle_hit(Hit::SwitchTab(Tab::Access)).unwrap();

        panel.handle_hit(Hit::ToggleInvite).unwrap();

        assert!(node.access.lock().unwrap().invitation().is_some());

        panel.handle_hit(Hit::ToggleInvite).unwrap();

        assert!(node.access.lock().unwrap().invitation().is_none());

        panel.view.port.set_text("43175");

        panel.handle_hit(Hit::SavePort).unwrap();

        panel.handle_hit(Hit::ToggleDiscovery).unwrap();

        let updated = Config::load(&home).unwrap();

        assert_eq!(updated.node.port, 43175);

        assert!(!updated.node.discovery);

        assert!(!panel.view.visible());

        unsafe {

            let mut win_rc = windows_sys::Win32::Foundation::RECT::default();

            assert_ne!(
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(panel.view.hwnd(), &mut win_rc),
                0
            );

            let work = Form::primary_work_area();

            let margin = panel.view.margin();

            assert_eq!(
                win_rc.right,
                (work.right - margin).max(work.left + (win_rc.right - win_rc.left))
            );

            assert_eq!(
                win_rc.bottom,
                (work.bottom - margin).max(work.top + (win_rc.bottom - win_rc.top))
            );

            assert_eq!(
                windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                    panel.view.hwnd(),
                    windows_sys::Win32::UI::WindowsAndMessaging::WM_NCHITTEST,
                    0,
                    0,
                ),
                windows_sys::Win32::UI::WindowsAndMessaging::HTCLIENT as isize
            );
        }

        panel.view.set_status(Status::Active);

        panel.view.set_status(Status::Idle);

        unsafe {

            let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());

            let icons = [1usize, 2, 3].map(|id| {

                let handle = windows_sys::Win32::UI::WindowsAndMessaging::LoadImageW(
                    module,
                    std::ptr::without_provenance(id),
                    windows_sys::Win32::UI::WindowsAndMessaging::IMAGE_ICON,
                    16,
                    16,
                    windows_sys::Win32::UI::WindowsAndMessaging::LR_SHARED,
                );

                assert!(!handle.is_null());

                handle
            });

            assert_ne!(icons[0], icons[1]);

            assert_ne!(icons[0], icons[2]);

            assert_ne!(icons[1], icons[2]);
        }
    }

    std::fs::remove_dir_all(home).unwrap();
}
