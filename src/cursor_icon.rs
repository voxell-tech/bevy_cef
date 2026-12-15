use async_channel::{Receiver, Sender};
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::PointerId;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::window::{CursorIcon, SystemCursorIcon};
use bevy_cef_core::prelude::CursorChangedMessage;

use crate::prelude::WebviewSource;

/// This plugin manages the system cursor icon by receiving updates from CEF and applying them to the application window's cursor icon.
///
/// CEF tells of a cursor only when the page changes it, so the cursor of each webview is kept
/// here and put on the window every frame the pointer is over that webview. A cursor that was put
/// once is lost to anything that draws the window's cursor afterwards, such as an app that
/// replaces it with its own.
pub(super) struct SystemCursorIconPlugin;

impl Plugin for SystemCursorIconPlugin {
    fn build(&self, app: &mut App) {
        let (tx, rx) = async_channel::unbounded();
        app.insert_resource(SystemCursorIconSender(tx))
            .insert_resource(SystemCursorIconReceiver(rx))
            .init_resource::<PageCursors>()
            .init_resource::<crate::resize::cursor::SystemCursorOverride>()
            .add_systems(Update, update_cursor_icon);
    }
}

/// The last cursor each webview's page asked for.
#[derive(Resource, Debug, Default, Deref, DerefMut)]
pub(crate) struct PageCursors(HashMap<Entity, SystemCursorIcon>);

#[derive(Resource, Debug, Deref)]
pub(crate) struct SystemCursorIconSender(Sender<CursorChangedMessage>);

#[derive(Resource, Debug)]
pub(crate) struct SystemCursorIconReceiver(pub(crate) Receiver<CursorChangedMessage>);

/// The webview that `hovered` or one of its ancestors is.
fn webview_of(
    hovered: Entity,
    parents: &Query<&ChildOf>,
    webviews: &Query<(), With<WebviewSource>>,
) -> Option<Entity> {
    core::iter::once(hovered)
        .chain(parents.iter_ancestors(hovered))
        .find(|entity| webviews.contains(*entity))
}

/// The cursor to show: the override, else the page cursor of the hovered webview.
fn cursor_to_show(
    cursor_override: Option<SystemCursorIcon>,
    hovered_webview: Option<Entity>,
    pages: &HashMap<Entity, SystemCursorIcon>,
) -> Option<SystemCursorIcon> {
    cursor_override.or_else(|| pages.get(&hovered_webview?).copied())
}

#[allow(clippy::too_many_arguments)]
fn update_cursor_icon(
    mut commands: Commands,
    receiver: Res<SystemCursorIconReceiver>,
    cursor_override: Res<crate::resize::cursor::SystemCursorOverride>,
    mut pages: ResMut<PageCursors>,
    hover_map: Option<Res<HoverMap>>,
    parents: Query<&ChildOf>,
    webviews: Query<(), With<WebviewSource>>,
    windows: Query<(Entity, Option<&CursorIcon>), With<Window>>,
    // Whether the windows show a cursor this system put.
    mut owned: Local<bool>,
) {
    while let Ok(CursorChangedMessage { webview, icon }) = receiver.0.try_recv() {
        pages.insert(webview, icon);
    }
    pages.retain(|webview, _| webviews.contains(*webview));

    let hovered = hover_map
        .as_deref()
        .and_then(|map| map.get(&PointerId::Mouse))
        .and_then(|hits| {
            hits.iter()
                .min_by(|(_, a), (_, b)| a.depth.total_cmp(&b.depth))
                .map(|(entity, _)| *entity)
        })
        .and_then(|entity| webview_of(entity, &parents, &webviews));
    let shown = cursor_to_show(cursor_override.get(), hovered, &pages);
    let wanted = match shown {
        Some(icon) => CursorIcon::System(icon),
        // The pointer left the webview: give the window its arrow back, once.
        None if *owned => CursorIcon::default(),
        None => return,
    };
    *owned = shown.is_some();

    for (window, current) in &windows {
        if current != Some(&wanted) {
            commands.entity(window).try_insert(wanted.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::picking::backend::HitData;
    use bevy::window::Window;

    use super::*;

    const HAND: SystemCursorIcon = SystemCursorIcon::Pointer;
    const BEAM: SystemCursorIcon = SystemCursorIcon::Text;

    /// A window, and a webview with a child.
    fn setup() -> (App, Entity, Entity, Entity) {
        let mut app = App::new();
        let (tx, rx) = async_channel::unbounded();
        app.insert_resource(SystemCursorIconSender(tx))
            .insert_resource(SystemCursorIconReceiver(rx))
            .init_resource::<PageCursors>()
            .init_resource::<crate::resize::cursor::SystemCursorOverride>()
            .add_systems(Update, update_cursor_icon);
        let window = app.world_mut().spawn(Window::default()).id();
        let webview = app
            .world_mut()
            .spawn(WebviewSource::new("about:blank"))
            .id();
        let child = app.world_mut().spawn(ChildOf(webview)).id();
        (app, window, webview, child)
    }

    fn hover(app: &mut App, hovered: Option<Entity>) {
        let mut map = HoverMap::default();
        if let Some(entity) = hovered {
            let hit = HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
            map.0
                .entry(PointerId::Mouse)
                .or_default()
                .insert(entity, hit);
        }
        app.insert_resource(map);
        app.update();
    }

    fn ask(app: &App, webview: Entity, icon: SystemCursorIcon) {
        app.world()
            .resource::<SystemCursorIconSender>()
            .try_send(CursorChangedMessage { webview, icon })
            .unwrap();
    }

    fn cursor(app: &App, window: Entity) -> Option<CursorIcon> {
        app.world().get::<CursorIcon>(window).cloned()
    }

    #[test]
    fn the_page_cursor_is_shown_while_the_pointer_is_over_the_webview() {
        let (mut app, window, webview, child) = setup();
        ask(&app, webview, HAND);
        hover(&mut app, Some(child));
        assert_eq!(cursor(&app, window), Some(CursorIcon::System(HAND)));

        // CEF says nothing more, and the app drew its own cursor meanwhile.
        app.world_mut().entity_mut(window).remove::<CursorIcon>();
        hover(&mut app, Some(webview));
        assert_eq!(cursor(&app, window), Some(CursorIcon::System(HAND)));
    }

    #[test]
    fn the_page_cursor_changes_and_the_arrow_returns_off_the_webview() {
        let (mut app, window, webview, _) = setup();
        ask(&app, webview, HAND);
        hover(&mut app, Some(webview));
        ask(&app, webview, BEAM);
        hover(&mut app, Some(webview));
        assert_eq!(cursor(&app, window), Some(CursorIcon::System(BEAM)));

        hover(&mut app, None);
        assert_eq!(cursor(&app, window), Some(CursorIcon::default()));
        // And a cursor the app sets afterwards is left alone.
        let other = CursorIcon::System(SystemCursorIcon::Crosshair);
        app.world_mut().entity_mut(window).insert(other.clone());
        hover(&mut app, None);
        assert_eq!(cursor(&app, window), Some(other));
    }

    #[test]
    fn a_webview_over_another_entity_shows_only_its_own_cursor() {
        let (mut app, window, webview, _) = setup();
        let other = app
            .world_mut()
            .spawn(WebviewSource::new("about:blank"))
            .id();
        ask(&app, webview, HAND);
        hover(&mut app, Some(other));
        assert_eq!(cursor(&app, window), None);
    }

    #[test]
    fn moving_to_a_webview_with_no_cursor_gives_the_arrow_back_once() {
        let (mut app, window, webview, _) = setup();
        let other = app
            .world_mut()
            .spawn(WebviewSource::new("about:blank"))
            .id();
        ask(&app, webview, HAND);
        hover(&mut app, Some(webview));
        hover(&mut app, Some(other));
        assert_eq!(cursor(&app, window), Some(CursorIcon::default()));
        let theirs = CursorIcon::System(SystemCursorIcon::Crosshair);
        app.world_mut().entity_mut(window).insert(theirs.clone());
        hover(&mut app, Some(other));
        assert_eq!(cursor(&app, window), Some(theirs));
    }

    #[test]
    fn an_override_wins_over_the_page_cursor() {
        let pages = HashMap::from([(Entity::from_raw_u32(1).unwrap(), HAND)]);
        let on = Entity::from_raw_u32(1);
        assert_eq!(cursor_to_show(None, on, &pages), Some(HAND));
        assert_eq!(
            cursor_to_show(Some(SystemCursorIcon::EwResize), on, &pages),
            Some(SystemCursorIcon::EwResize)
        );
        assert_eq!(cursor_to_show(None, None, &pages), None);
    }
}
