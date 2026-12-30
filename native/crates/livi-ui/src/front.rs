// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::state::Front;

use crate::Page;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Go {
    Stay,
    Landing,
    Open(Page),
    Ask { then: Page },
    AfterAsk(Page),
}

pub struct Now {
    pub page: Page,
    pub streaming: bool,
    pub ask_open: bool,
    pub after_ask: Option<Page>,
}

pub fn follow(front: Front, now: &Now, before_camera: &mut Option<Page>) -> Go {
    if front == Front::Camera {
        if now.page == Page::Camera {
            return Go::Stay;
        }
        *before_camera = Some(match now.page {
            Page::Interaction => now.after_ask.unwrap_or(Page::Projection),
            page => page,
        });
        return Go::Open(Page::Camera);
    }
    let back = before_camera.take();
    let target = match front {
        Front::Projection => Some(Page::Projection),
        _ => back,
    };
    match (now.page, target) {
        (Page::Interaction, Some(page)) => Go::AfterAsk(page),
        (Page::Camera, Some(then)) if back.is_some() && now.ask_open => Go::Ask { then },
        (Page::Camera, Some(page)) => Go::Open(page),
        (Page::Projection, _) if front == Front::Projection => Go::Stay,
        (Page::Projection, _) if front == Front::Livi && !now.streaming => Go::Stay,
        (Page::Projection, _) => Go::Landing,
        (_, Some(page)) if front == Front::Projection => Go::Open(page),
        _ => Go::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(page: Page) -> Now {
        Now {
            page,
            streaming: true,
            ask_open: false,
            after_ask: None,
        }
    }

    #[test]
    fn the_camera_opens_from_every_page_and_goes_back() {
        for (page, front) in [
            (Page::Projection, Front::Projection),
            (Page::Projection, Front::Livi),
            (Page::Media, Front::Livi),
            (Page::Dashboard, Front::Cluster),
            (Page::Settings, Front::Livi),
        ] {
            let mut back = None;
            assert_eq!(
                follow(Front::Camera, &on(page), &mut back),
                Go::Open(Page::Camera)
            );
            assert_eq!(
                follow(front, &on(Page::Camera), &mut back),
                Go::Open(page),
                "{page:?}"
            );
            assert_eq!(back, None);
        }
    }

    #[test]
    fn a_page_chosen_while_reversing_stays() {
        let mut back = None;
        follow(Front::Camera, &on(Page::Dashboard), &mut back);
        assert_eq!(follow(Front::Livi, &on(Page::Media), &mut back), Go::Stay);
        assert_eq!(back, None);
    }

    #[test]
    fn the_camera_tab_stays_when_chosen_by_hand() {
        let mut back = None;
        assert_eq!(
            follow(Front::Camera, &on(Page::Camera), &mut back),
            Go::Stay
        );
        assert_eq!(follow(Front::Livi, &on(Page::Camera), &mut back), Go::Stay);
    }

    #[test]
    fn an_open_question_comes_back_after_the_camera() {
        let mut back = None;
        let asked = Now {
            ask_open: true,
            after_ask: Some(Page::Media),
            ..on(Page::Interaction)
        };
        assert_eq!(
            follow(Front::Camera, &asked, &mut back),
            Go::Open(Page::Camera)
        );
        let camera = Now {
            ask_open: true,
            ..on(Page::Camera)
        };
        assert_eq!(
            follow(Front::Livi, &camera, &mut back),
            Go::Ask { then: Page::Media }
        );
    }

    #[test]
    fn a_question_asked_while_reversing_leads_back_to_the_page_before() {
        let mut back = None;
        follow(Front::Camera, &on(Page::Media), &mut back);
        assert_eq!(
            follow(Front::Livi, &on(Page::Interaction), &mut back),
            Go::AfterAsk(Page::Media)
        );
    }

    #[test]
    fn the_projection_comes_and_goes() {
        let mut back = None;
        let mut go = |front, now: Now| follow(front, &now, &mut back);
        assert_eq!(
            go(Front::Projection, on(Page::Media)),
            Go::Open(Page::Projection)
        );
        assert_eq!(go(Front::Projection, on(Page::Projection)), Go::Stay);
        assert_eq!(
            go(Front::Projection, on(Page::Interaction)),
            Go::AfterAsk(Page::Projection)
        );
        assert_eq!(go(Front::Livi, on(Page::Interaction)), Go::Stay);
        assert_eq!(go(Front::Livi, on(Page::Projection)), Go::Landing);
        let waiting = Now {
            streaming: false,
            ..on(Page::Projection)
        };
        assert_eq!(go(Front::Livi, waiting), Go::Stay);
    }
}
