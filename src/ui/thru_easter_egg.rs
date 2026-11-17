//! A brief, session-local greeting on the first visit to Thru.
use ratatui::prelude::*;
use std::time::{Duration, Instant};

const SLOGAN: &str = "The only way out is Thru.";
const FLIGHT: Duration = Duration::from_secs(1);
const TOTAL: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct ThruEasterEgg {
    seen: bool,
    started_at: Option<Instant>,
}

impl ThruEasterEgg {
    pub(super) fn select_chain(&mut self, chain: Option<&str>) {
        if chain != Some("thru") {
            self.started_at = None;
        } else if !self.seen {
            self.seen = true;
            self.started_at = Some(Instant::now());
        }
    }

    pub(super) fn header_title(&self, width: u16) -> Option<Line<'static>> {
        animation_frame(self.started_at?.elapsed(), width)
    }
}

fn animation_frame(elapsed: Duration, width: u16) -> Option<Line<'static>> {
    // Leave the normal header intact if the greeting cannot fit.
    if width < SLOGAN.len() as u16 + 8 || elapsed >= TOTAL {
        return None;
    }
    if elapsed < FLIGHT {
        let bird = if (elapsed.as_millis() / 250).is_multiple_of(2) {
            "~(o)>"
        } else {
            "^(o)>"
        };
        let distance = width as usize - bird.len();
        let offset = distance * elapsed.as_millis() as usize / FLIGHT.as_millis() as usize;
        Some(Line::from(vec![
            Span::raw(" ".repeat(offset)),
            Span::styled(bird, Style::default().fg(Color::LightCyan).bold()),
            Span::raw(" ".repeat(distance - offset)),
        ]))
    } else {
        let color = if elapsed < Duration::from_millis(2250) {
            Color::LightCyan
        } else if elapsed < Duration::from_millis(2750) {
            Color::Cyan
        } else {
            Color::DarkGray
        };
        Some(Line::styled(
            format!(" (o)> {SLOGAN} "),
            Style::default().fg(color).bold(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Portfolio, ui::View};
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn only_the_first_visit_plays_and_leaving_cancels_it() {
        let mut portfolio = Portfolio::default();
        for chain in ["solana", "thru"] {
            portfolio.chains.insert(chain.into(), Default::default());
        }
        let mut view = View::default();
        view.cycle_chain(&portfolio);
        assert_eq!(view.chain.as_deref(), Some("solana"));
        assert!(view.thru_easter_egg.started_at.is_none());
        assert!(!view.thru_easter_egg.seen);

        view.cycle_chain(&portfolio);
        assert_eq!(view.chain.as_deref(), Some("thru"));
        let first_start = view.thru_easter_egg.started_at.unwrap();
        view.cycle_wallet(&portfolio);
        assert_eq!(view.thru_easter_egg.started_at, Some(first_start));

        view.cycle_chain(&portfolio);
        assert!(view.thru_easter_egg.started_at.is_none());
        view.cycle_chain(&portfolio);
        view.cycle_chain(&portfolio);
        assert_eq!(view.chain.as_deref(), Some("thru"));
        assert!(view.thru_easter_egg.started_at.is_none());
        assert!(view.thru_easter_egg.seen);
    }

    #[test]
    fn bird_moves_then_slogan_fades_and_expires_without_sleeping() {
        let first = animation_frame(Duration::ZERO, 44).unwrap().to_string();
        let later = animation_frame(Duration::from_millis(750), 44)
            .unwrap()
            .to_string();
        assert!(first.find("(o)>").unwrap() < later.find("(o)>").unwrap());
        assert!(!first.contains(SLOGAN));
        let message = animation_frame(FLIGHT, 44).unwrap();
        assert!(message.to_string().contains(SLOGAN));
        assert_eq!(message.style.fg, Some(Color::LightCyan));
        let fading = animation_frame(Duration::from_millis(2900), 44).unwrap();
        assert!(fading.to_string().contains(SLOGAN));
        assert_eq!(fading.style.fg, Some(Color::DarkGray));
        assert!(animation_frame(TOTAL, 44).is_none());
        assert!(animation_frame(Duration::ZERO, 20).is_none());
    }

    #[test]
    fn greeting_uses_the_header_border_without_covering_portfolio_panels() {
        for (width, height) in [(70, 23), (100, 30), (160, 42)] {
            let portfolio = Portfolio::default();
            let mut view = View {
                chain: Some("thru".into()),
                ..Default::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let draw = |terminal: &mut Terminal<TestBackend>, view: &mut View| {
                terminal
                    .draw(|frame| {
                        crate::ui::draw(
                            frame,
                            &portfolio,
                            view,
                            &Default::default(),
                            &Default::default(),
                            false,
                        );
                    })
                    .unwrap();
                terminal.backend().buffer().clone()
            };
            let before = draw(&mut terminal, &mut view);
            view.thru_easter_egg.started_at = Some(Instant::now() - Duration::from_millis(1200));
            let after = draw(&mut terminal, &mut view);
            let border = (0..width)
                .map(|x| after[(x, 3)].symbol())
                .collect::<String>();
            assert!(border.contains(SLOGAN), "{width}x{height}: {border}");
            assert!(border.contains("crypto-portfolio-tui"));
            for y in (0..height).filter(|y| *y != 3) {
                for x in 0..width {
                    assert_eq!(before[(x, y)], after[(x, y)], "Changed cell at {x},{y}");
                }
            }
        }
    }
}
