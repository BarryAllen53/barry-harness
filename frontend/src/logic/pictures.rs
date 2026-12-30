use std::sync::Arc;

use bh_types::{
    ContentBlock, ImageBlock,
    ipc::{Attachment, ToolPreview},
};

const GENERATED: &str = "saved the generated image to ";
const PICTURE_ENDINGS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picture {
    Data(Arc<ImageBlock>),
    File(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    pub picture: Option<Picture>,
}

pub fn is_picture_path(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    PICTURE_ENDINGS.iter().any(|ending| path.ends_with(ending))
}

pub fn data_url(image: &ImageBlock) -> Option<String> {
    let kind = image.media_type.strip_prefix("image/")?;
    matches!(kind, "png" | "jpeg" | "gif" | "webp")
        .then(|| format!("data:{};base64,{}", image.media_type, image.data))
}

pub fn attached(attachment: &Attachment) -> Attached {
    match attachment {
        Attachment::Path { path } => Attached {
            name: path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned(),
            picture: is_picture_path(path).then(|| Picture::File(path.clone())),
        },
        Attachment::Inline {
            name,
            media_type,
            data,
        } => Attached {
            name: name.clone(),
            picture: media_type.starts_with("image/").then(|| {
                Picture::Data(Arc::new(ImageBlock {
                    media_type: media_type.clone(),
                    data: data.clone(),
                }))
            }),
        },
    }
}

pub fn stored(block: &ContentBlock) -> Option<Attached> {
    match block {
        ContentBlock::Image(image) => {
            let kind = image
                .media_type
                .strip_prefix("image/")
                .unwrap_or(&image.media_type)
                .to_ascii_uppercase();
            Some(Attached {
                name: format!("image ({kind})"),
                picture: Some(Picture::Data(Arc::new(image.clone()))),
            })
        }
        ContentBlock::Text(text) => {
            let rest = text.text.strip_prefix("<attachment name=\"")?;
            let (name, _) = rest.split_once('"')?;
            (!name.is_empty()).then(|| Attached {
                name: name.to_owned(),
                picture: None,
            })
        }
        _ => None,
    }
}

pub fn of_tool(name: &str, preview: &ToolPreview) -> Vec<Picture> {
    if name == "generate_image" {
        return preview
            .note
            .as_deref()
            .and_then(|note| note.trim().strip_prefix(GENERATED))
            .map(|path| Picture::File(path.to_owned()))
            .into_iter()
            .collect();
    }
    preview
        .images
        .iter()
        .map(|image| Picture::Data(Arc::new(image.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use bh_types::{
        ImageBlock,
        ipc::{Attachment, ToolPreview},
    };

    use super::{Picture, attached, data_url, of_tool};

    fn image(media_type: &str) -> ImageBlock {
        ImageBlock {
            media_type: media_type.to_owned(),
            data: "AA==".to_owned(),
        }
    }

    #[test]
    fn only_raster_images_become_an_address() {
        assert_eq!(
            data_url(&image("image/png")).as_deref(),
            Some("data:image/png;base64,AA==")
        );
        assert_eq!(data_url(&image("image/svg+xml")), None);
        assert_eq!(data_url(&image("text/html")), None);
    }

    #[test]
    fn an_attached_file_shows_a_picture_only_when_it_is_one() {
        let path = |path: &str| {
            attached(&Attachment::Path {
                path: path.to_owned(),
            })
        };
        let photo = path("C:\\Photos\\Cat.PNG");
        assert_eq!(photo.name, "Cat.PNG");
        assert_eq!(
            photo.picture,
            Some(Picture::File("C:\\Photos\\Cat.PNG".to_owned()))
        );
        assert_eq!(path("C:\\notes.txt").picture, None);
    }

    #[test]
    fn a_generated_image_is_read_from_the_path_in_its_result() {
        let preview = ToolPreview {
            note: Some("saved the generated image to .barry/images/a b.png".to_owned()),
            ..ToolPreview::default()
        };
        assert_eq!(
            of_tool("generate_image", &preview),
            [Picture::File(".barry/images/a b.png".to_owned())]
        );
        assert_eq!(of_tool("read_file", &preview), []);
        let shot = ToolPreview {
            images: vec![image("image/png")],
            ..ToolPreview::default()
        };
        assert_eq!(of_tool("screenshot", &shot).len(), 1);
    }
}
