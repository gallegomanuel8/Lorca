//! Barra de pestañas deslizable: cuando las pestañas no caben, la fila se desplaza a los
//! lados (flechas ‹ ›, rueda del ratón) y la pestaña activa se mantiene a la vista.
//!
//! Aquí solo están las medidas y las cuentas; la vista está en `app.rs` (`tab_bar`). Los
//! anchos llegan de `sensor` de iced: de cada pestaña, del botón «+», de la zona que
//! ocupan las pestañas y del trozo visible de la fila (`viewport`).

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

/// Separación entre pestañas.
pub const SPACING: f32 = 2.0;
/// Identificador del `scrollable` de la fila.
pub const SCROLL_ID: &str = "tab-strip";
/// Lo que avanza un clic en una flecha.
pub const ARROW_STEP: f32 = 160.0;
/// Lo que avanza cada paso mientras se mantiene pulsada una flecha.
pub const HOLD_STEP: f32 = 18.0;
/// Espera antes de empezar a repetir al mantener pulsada una flecha.
pub const HOLD_DELAY: Duration = Duration::from_millis(350);
/// Intervalo entre pasos al mantenerla pulsada.
pub const HOLD_TICK: Duration = Duration::from_millis(16);
/// Píxeles por línea de la rueda del ratón (como el `scrollable` de iced).
pub const WHEEL_LINE: f32 = 60.0;

/// Medidas y estado de la fila de pestañas, con las pestañas identificadas por `Id`
/// (`Id` en la aplicación).
#[derive(Debug)]
pub struct TabStrip<Id> {
    /// Ancho de cada pestaña.
    widths: HashMap<Id, f32>,
    /// Ancho del botón «+».
    new_tab: f32,
    /// Ancho de la zona de las pestañas (flechas, fila y «+»; sin la lista).
    area: f32,
    /// Ancho de la parte visible de la fila.
    viewport: f32,
    /// Desplazamiento actual de la fila.
    offset: f32,
    /// Pestaña que ya se ha llevado a la vista (`None` = volver a comprobar).
    revealed: Option<Id>,
    /// Flecha mantenida pulsada: sentido (−1 izquierda, 1 derecha) y desde cuándo.
    hold: Option<(f32, Instant)>,
}

impl<Id> Default for TabStrip<Id> {
    fn default() -> Self {
        Self {
            widths: HashMap::new(),
            new_tab: 0.0,
            area: 0.0,
            viewport: 0.0,
            offset: 0.0,
            revealed: None,
            hold: None,
        }
    }
}

impl<Id: Copy + Eq + Hash> TabStrip<Id> {
    pub fn set_tab_width(&mut self, id: Id, width: f32) {
        if self.widths.insert(id, width) != Some(width) {
            self.revealed = None;
        }
    }

    pub fn set_new_tab_width(&mut self, width: f32) {
        self.new_tab = width;
    }

    pub fn set_area(&mut self, width: f32) {
        if self.area != width {
            self.area = width;
            self.revealed = None;
        }
    }

    pub fn set_viewport(&mut self, width: f32) {
        if self.viewport != width {
            self.viewport = width;
            self.revealed = None;
        }
    }

    /// Desplazamiento que publica el `scrollable` al moverse.
    pub fn set_offset(&mut self, offset: f32) {
        self.offset = offset;
    }

    /// Ancho de todas las pestañas de `order` juntas.
    pub fn content_width(&self, order: &[Id]) -> f32 {
        let tabs: f32 = order
            .iter()
            .map(|id| self.widths.get(id).copied().unwrap_or(0.0))
            .sum();
        tabs + SPACING * order.len().saturating_sub(1) as f32
    }

    /// ¿Las pestañas y el «+» no caben en la zona? Entonces se ven las flechas y el «+»
    /// queda fijo a la derecha. La comparación no depende de dónde esté el «+» (la zona
    /// mide lo mismo en los dos casos), así que no oscila.
    pub fn overflows(&self, order: &[Id]) -> bool {
        self.area > 0.0 && self.content_width(order) + SPACING + self.new_tab > self.area + 0.5
    }

    fn max_offset(&self, order: &[Id]) -> f32 {
        (self.content_width(order) - self.viewport).max(0.0)
    }

    /// ¿Se puede desplazar hacia la izquierda (−1) o la derecha (1)?
    pub fn can_scroll(&self, order: &[Id], direction: f32) -> bool {
        if !self.overflows(order) {
            return false;
        }
        if direction < 0.0 {
            self.offset > 0.5
        } else {
            self.offset < self.max_offset(order) - 0.5
        }
    }

    /// Posición de destino al desplazar `delta` píxeles (sin salirse de la fila).
    pub fn scrolled_by(&self, order: &[Id], delta: f32) -> f32 {
        (self.offset + delta).clamp(0.0, self.max_offset(order))
    }

    /// Si hace falta, desplazamiento que deja a la vista la pestaña `active` (lo justo:
    /// pegada al borde por el que asomaba). Solo una vez por pestaña o cambio de medidas,
    /// para no pelear con quien desplaza la fila a mano.
    pub fn reveal(&mut self, order: &[Id], active: Option<Id>) -> Option<f32> {
        let active = active?;
        if self.revealed == Some(active) {
            return None;
        }
        if !self.overflows(order) || self.viewport <= 0.0 {
            // Sin desbordamiento no hay nada que mover, pero se comprobará de nuevo si
            // cambian las medidas.
            self.offset = 0.0;
            return None;
        }
        let index = order.iter().position(|id| *id == active)?;
        let width = *self.widths.get(&active)?;
        self.revealed = Some(active);
        let start = self.content_width(order.get(..index)?) + if index > 0 { SPACING } else { 0.0 };
        let end = start + width;
        let target = if start < self.offset {
            start
        } else if end > self.offset + self.viewport {
            end - self.viewport
        } else {
            return None;
        };
        let target = target.clamp(0.0, self.max_offset(order));
        self.offset = target;
        Some(target)
    }

    /// Flecha pulsada (`Some(sentido)`) o soltada (`None`).
    pub fn set_hold(&mut self, direction: Option<f32>) {
        self.hold = direction.map(|direction| (direction, Instant::now()));
    }

    pub fn holding(&self) -> bool {
        self.hold.is_some()
    }

    /// Paso de la repetición: lo que hay que desplazar ahora (nada durante la espera).
    pub fn hold_step(&self, now: Instant) -> Option<f32> {
        let (direction, since) = self.hold?;
        (now.duration_since(since) >= HOLD_DELAY).then_some(direction * HOLD_STEP)
    }

    /// Olvida las medidas de las pestañas que ya no están.
    pub fn retain(&mut self, order: &[Id]) {
        if self.widths.len() > order.len() {
            self.widths.retain(|id, _| order.contains(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: u64) -> Vec<u64> {
        (1..=n).collect()
    }

    /// Cinco pestañas de 100 px en una zona de 300 (vista de 220: flechas y «+» fuera).
    fn strip(order: &[u64]) -> TabStrip<u64> {
        let mut strip = TabStrip::default();
        for id in order {
            strip.set_tab_width(*id, 100.0);
        }
        strip.set_new_tab_width(30.0);
        strip.set_area(300.0);
        strip.set_viewport(220.0);
        strip
    }

    #[test]
    fn overflow_counts_the_new_tab_button() {
        let order = ids(5);
        let mut strip = strip(&order);
        assert_eq!(strip.content_width(&order), 508.0);
        assert!(strip.overflows(&order));
        strip.set_area(540.0);
        assert!(!strip.overflows(&order));
        strip.set_area(539.0);
        assert!(strip.overflows(&order));
    }

    #[test]
    fn reveal_brings_the_active_tab_into_view_once() {
        let order = ids(5);
        let mut strip = strip(&order);
        // La cuarta empieza en 306 y acaba en 406: se pega al borde derecho.
        assert_eq!(strip.reveal(&order, order.get(3).copied()), Some(186.0));
        assert_eq!(strip.reveal(&order, order.get(3).copied()), None);
        // La primera asoma por la izquierda.
        assert_eq!(strip.reveal(&order, order.first().copied()), Some(0.0));
        // Una que ya se ve no mueve nada.
        assert_eq!(strip.reveal(&order, order.get(1).copied()), None);
        // La última, hasta el final de la fila.
        assert_eq!(strip.reveal(&order, order.get(4).copied()), Some(288.0));
    }

    #[test]
    fn arrows_know_the_ends() {
        let order = ids(5);
        let mut strip = strip(&order);
        assert!(!strip.can_scroll(&order, -1.0));
        assert!(strip.can_scroll(&order, 1.0));
        assert_eq!(strip.scrolled_by(&order, -50.0), 0.0);
        assert_eq!(strip.scrolled_by(&order, 1000.0), 288.0);
        strip.set_offset(288.0);
        assert!(!strip.can_scroll(&order, 1.0));
        assert!(strip.can_scroll(&order, -1.0));
    }

    #[test]
    fn holding_repeats_after_a_delay() {
        let mut strip = TabStrip::<u64>::default();
        strip.set_hold(Some(1.0));
        let start = Instant::now();
        assert_eq!(strip.hold_step(start), None);
        assert_eq!(strip.hold_step(start + HOLD_DELAY), Some(HOLD_STEP));
        strip.set_hold(None);
        assert_eq!(strip.hold_step(start + HOLD_DELAY), None);
    }
}
