use super::*;

#[test]

fn pairing_shortcut_and_tab_highlight_independently() {

    let form = Form::new("DevRelay test").unwrap();

    let vm = ViewModel {
        version:     "",
        tab:         Tab::Live,
        status:      Status::Idle,
        address:     "",
        fingerprint: "",
        copied:      None,
        sessions:    &[],
        peers:       &[],
        invitation:  None,
        mcps:        &[],
        draft:       None,
        saved_port:  43170,
        discovery:   false,
        autostart:   false,
    };

    form.render(&vm);

    let mut targets: Vec<_> = form
        .shared
        .borrow()
        .hits
        .iter()
        .filter_map(|&(rect, hit)| (hit == Hit::SwitchTab(Tab::Access)).then_some(rect))
        .collect();

    targets.sort_by_key(|rect| rect.y);

    let &[manage, tab] = targets.as_slice() else {

        panic!("概览页应同时提供管理配对按钮和配对与设置页签");
    };

    let mouse = |message, target: Rect| {

        let x = target.x + target.w / 2;

        let y = target.y + target.h / 2;

        unsafe {

            SendMessageW(form.hwnd(), message, 0, (x | (y << 16)) as LPARAM);
        }
    };

    let background = |rect: Rect| {

        let st = form.shared.borrow();

        unsafe {

            GetPixel(st.canvas.hdc, rect.x + st.canvas.px(4.0), rect.y + rect.h / 2)
        }
    };

    for (target, hover_bg, press_bg, tab_bg) in [
        (manage, theme::SECONDARY_HOVER, theme::SECONDARY_PRESS, theme::FTR_BG),
        (tab, theme::SECONDARY_BG, theme::SECONDARY_BG, theme::CARD_BG),
    ] {

        for (message, manage_bg) in [(WM_MOUSEMOVE, hover_bg), (WM_LBUTTONDOWN, press_bg)] {

            mouse(message, target);

            form.render(&vm);

            assert_eq!(background(manage), manage_bg.colorref());

            assert_eq!(background(tab), tab_bg.colorref());
        }

        mouse(WM_LBUTTONUP, target);

        assert!(matches!(
            form.shared.borrow().queue.back(),
            Some(Event::Hit(Hit::SwitchTab(Tab::Access)))
        ));
    }

    mouse(WM_LBUTTONDOWN, manage);

    mouse(WM_LBUTTONUP, tab);

    assert!(matches!(form.shared.borrow().queue.back(), Some(Event::EditChanged)));

    let sessions = [(); 3].map(|_| SessionCard {
        batch:   String::new(),
        state:   String::new(),
        workdir: String::new(),
        peer:    String::new(),
    });

    let vm = ViewModel {
        sessions: &sessions,
        ..vm
    };

    form.scroll_to_bottom();

    form.render(&vm);

    unsafe {

        SendMessageW(form.hwnd(), WM_MOUSEWHEEL, 120 << 16, 0);
    }

    form.render(&vm);

    let clipped = form
        .shared
        .borrow()
        .hits
        .iter()
        .find_map(|&(rect, hit)| (hit == Hit::SwitchTab(Tab::Access) && rect.h < manage.h).then_some(rect))
        .unwrap();

    mouse(WM_MOUSEMOVE, clipped);

    form.render(&vm);

    assert_eq!(background(clipped), theme::SECONDARY_HOVER.colorref());

    assert_eq!(background(tab), theme::FTR_BG.colorref());
}
