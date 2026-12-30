//! Image preview: the terminal picker and its decode/resize threads.

use std::{
    thread,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
};

use image::DynamicImage;
use anyhow::{bail, Result};
use ratatui_image::{
    thread::{ResizeRequest, ResizeResponse, ThreadProtocol},
    errors::Errors,
    picker::Picker,
};

use crate::utils::{file_type_label, LatestSlot};

use super::App;

pub type Response = Result<ResizeResponse, Errors>;

/// The path the preview thread was asked for, and what to show for it.
pub type PreviewUpdate = (PathBuf, Preview);

/// What the preview thread produced for one file.
#[derive(Debug)]
pub enum Preview {
    Image(DynamicImage),

    /// Not an image: its MIME label, shown instead.
    FileType(String),
}

#[derive(Default)]
pub struct ImagePreview {
    picker: Option<Picker>,
    protocol: Option<ThreadProtocol>,
    path_queue: Option<LatestSlot<PathBuf>>,
    resize_sender: Option<Sender<ResizeRequest>>,
}

impl ImagePreview {
    /// Whether the terminal supports image preview.
    pub fn with_image_feat(&self) -> bool {
        self.picker.is_some()
    }

    /// The image protocol chosen for the real terminal, if it supports images.
    pub fn protocol_type(&self) -> Option<ratatui_image::picker::ProtocolType> {
        self.picker.as_ref().map(|picker| picker.protocol_type())
    }

    /// The size of one terminal cell in pixels `(width, height)`.
    pub fn font_size(&self) -> Option<(u16, u16)> {
        self.picker.as_ref().map(|picker| picker.font_size())
    }

    pub fn make_protocol(&mut self, image: DynamicImage) -> Result<()> {
        if self.picker.is_none() {
            bail!("Unable to setup image picker");
        }

        let rtx: Sender<ResizeRequest>;
        if let Some(ref sender) = self.resize_sender {
            rtx = sender.to_owned();
        } else {
            bail!("Unable to init image protocol thread");
        }

        let stateful = self.picker
            .as_ref()
            .unwrap()
            .new_resize_protocol(image);

        if let Some(protocol) = self.protocol.as_mut() {
            // Keep the ThreadProtocol and its monotonically increasing id, so
            // a resize answer for an older image cannot be taken for this one.
            protocol.replace_protocol(stateful);
        } else {
            self.protocol = Some(ThreadProtocol::new(rtx, Some(stateful)));
        }

        Ok(())
    }

    /// Drop the image data while keeping the resize protocol for the next image.
    pub fn clear_protocol(&mut self) {
        if let Some(protocol) = self.protocol.as_mut() {
            protocol.empty_protocol();
        }
    }

    pub fn image_protocol(&mut self) -> Option<&mut ThreadProtocol> {
        match self.protocol {
            Some(ref mut _ref) => Some(_ref),
            None => None,
        }
    }

    /// Ask the preview thread for `path`.
    pub fn send_path(&self, path: PathBuf) -> Result<()> {
        let Some(queue) = self.path_queue.as_ref() else {
            bail!("The preview thread is not running")
        };

        if !queue.set(path) {
            bail!("The preview thread is gone")
        }

        Ok(())
    }
}

impl Drop for ImagePreview {
    fn drop(&mut self) {
        if let Some(queue) = &self.path_queue {
            queue.close();
        }
    }
}

impl<'a> App<'a> {
    pub fn init_image_picker(
        &mut self
    ) -> Option<(LatestSlot<Response>, LatestSlot<PreviewUpdate>)>
    {
        let preview = &mut self.image_preview;

        let picker = Picker::from_query_stdio();
        if picker.is_err() {
            return None
        }

        preview.picker = Some(picker.unwrap());

        let path_queue: LatestSlot<PathBuf> = LatestSlot::new();
        let decode_queue = path_queue.clone();
        let images: LatestSlot<PreviewUpdate> = LatestSlot::new();
        let image_worker = images.clone();
        let (resize_tx, resize_rx) = mpsc::channel::<ResizeRequest>();
        let requests: LatestSlot<ResizeRequest> = LatestSlot::new();
        let dispatch_requests = requests.clone();
        let resize_requests = requests.clone();
        let responses: LatestSlot<Response> = LatestSlot::new();
        let resize_responses = responses.clone();

        // ThreadProtocol's own sender cannot be replaced, so drain its channel
        // into a one-slot handoff. A new resize request drops an older one
        // instead of leaving every viewed image queued in memory.
        thread::spawn(move || {
            while let Ok(request) = resize_rx.recv() {
                if !dispatch_requests.set(request) {
                    break;
                }
            }

            dispatch_requests.close();
        });

        thread::spawn(move || {
            while let Some(request) = resize_requests.take() {
                if !resize_responses.set(request.resize_encode()) {
                    break;
                }
            }

            resize_responses.close();
        });

        // Decode thread: the slot blocks while nothing is asked for, so it
        // costs nothing between previews.
        thread::spawn(move || {
            while let Some(path) = decode_queue.take() {
                let preview = match get_image_info(&path) {
                    Ok(Some(image)) => Preview::Image(image),
                    // Not an image, or it cannot be read: show its type.
                    _ => Preview::FileType(file_type_label(&path)),
                };

                if !image_worker.set((path, preview)) {
                    break
                }
            }

            image_worker.close();
        });

        preview.path_queue = Some(path_queue);
        preview.resize_sender = Some(resize_tx);

        Some((responses, images))
    }
}

pub fn get_image_info<P: AsRef<Path>>(path: P) -> Result<Option<DynamicImage>> {
    let img = image::ImageReader::open(path)?.decode();

    if img.is_err() {
        return Ok(None)
    }

    Ok(Some(img.unwrap()))
}

#[cfg(test)]
mod test {
    use ratatui::layout::Rect;
    use ratatui_image::Resize;

    use super::*;

    #[test]
    fn test_clear_protocol_drops_the_loaded_image() {
        let (resize_tx, _resize_rx) = mpsc::channel();
        let mut preview = ImagePreview {
            picker: Some(Picker::halfblocks()),
            protocol: None,
            path_queue: None,
            resize_sender: Some(resize_tx),
        };

        preview
            .make_protocol(DynamicImage::new_rgba8(4, 4))
            .unwrap();
        let area = Rect::new(0, 0, 80, 40);
        assert!(
            preview
                .protocol
                .as_ref()
                .unwrap()
                .size_for(Resize::Fit(None), area)
                .is_some()
        );

        preview.clear_protocol();
        assert!(
            preview
                .protocol
                .as_ref()
                .unwrap()
                .size_for(Resize::Fit(None), area)
                .is_none()
        );
    }
}
