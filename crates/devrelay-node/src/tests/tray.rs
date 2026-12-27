use super::*;

#[tokio::test]

async fn hidden_form_roundtrip_and_registration_checks() {

    let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    std::fs::create_dir_all(&home).unwrap();

    {

        let node = Arc::new(Node::new(home.clone(), relay_core::new_id()).unwrap());

        let mut panel = Panel {
            node:     &node,
            view:     Form::new("DevRelay test", "127.0.0.1:43170", &node.id).unwrap(),
            settings: Config::load(&home).unwrap(),
            peers:    vec![],
            projects: vec![],
            runtime:  Handle::current(),
            events:   mpsc::channel().0,
        };

        panel.populate().unwrap();

        assert!(!panel.view.visible());

        assert!(!panel.view.startup.checked());

        panel.command(TEMPLATE).unwrap();

        panel.save().unwrap();

        assert_eq!(panel.view.services.index(), Some(0));

        let config = Config::load(&home).unwrap();

        assert_eq!(config.mcp.len(), 2);

        assert_eq!(config.mcp[0].name, "mcdk");

        assert_eq!(config.mcp[1].name, "ugcaskq");

        panel.command(TEMPLATE).unwrap();

        assert!(panel.save().is_err());

        assert_eq!(Config::load(&home).unwrap().mcp.len(), 2);

        panel.command(RELOAD).unwrap();

        node.access.lock().unwrap().open().unwrap();

        panel.refresh();

        assert!(panel.view.code.value().contains("配对码"));

        panel.command(CANCEL).unwrap();

        assert!(node.access.lock().unwrap().invitation().is_none());

        assert!(!panel.view.visible());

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
