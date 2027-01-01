use crate::pixels::{self, Picture, Pixels};
use crate::{Error, Format};

pub(crate) fn encode(picture: &Picture) -> Result<Vec<u8>, Error> {
    let fail = |why: String| Error::Encode { format: Format::Qoi, why };
    let Pixels::Eight(rgba) = &picture.pixels else { return Err(fail("expected 8-bit pixels".into())) };
    let rgb;
    let data: &[u8] = if picture.is_opaque() {
        rgb = pixels::without_alpha(rgba)?;
        &rgb
    } else {
        rgba
    };
    qoi::encode_to_vec(data, picture.width, picture.height).map_err(|e| fail(e.to_string()))
}
