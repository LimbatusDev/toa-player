use super::{Desktop, Music};
use slint::{ComponentHandle, Model};
use std::rc::Rc;

impl Desktop {
    pub fn bind_spectrum<const N: usize>(
        &self,
        frame: impl Fn(bool) -> Option<[f32; N]> + 'static,
    ) {
        let bands = Rc::new(slint::VecModel::from(vec![0.; N]));
        self.ui.global::<Music>().set_spectrum(bands.clone().into());
        self.ui.on_spectrum_frame(move |active| {
            if let Some(levels) = frame(active) {
                for (i, level) in levels.into_iter().enumerate() {
                    if bands.row_data(i) != Some(level) {
                        bands.set_row_data(i, level);
                    }
                }
            }
        });
    }
}
