use super::{Desktop, Music};
use crate::adapters::outbound::audio::Spectrum;
use slint::{ComponentHandle, Model};
use std::rc::Rc;

impl Desktop {
    pub fn bind_spectrum(&self, spectrum: Spectrum) {
        let bands = Rc::new(slint::VecModel::from(vec![0.; Spectrum::BANDS]));
        self.ui.global::<Music>().set_spectrum(bands.clone().into());
        self.ui.on_spectrum_frame(move |active| {
            if let Some(levels) = spectrum.frame(active) {
                for (i, level) in levels.into_iter().enumerate() {
                    if bands.row_data(i) != Some(level) {
                        bands.set_row_data(i, level);
                    }
                }
            }
        });
    }
}
