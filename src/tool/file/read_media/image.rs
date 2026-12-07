use std::path::Path;

use async_openai::types::chat::{
    ChatCompletionRequestMessageContentPartImageArgs,
    ChatCompletionRequestMessageContentPartTextArgs, ChatCompletionRequestUserMessageArgs,
    ChatCompletionRequestUserMessageContentPart, CreateChatCompletionRequestArgs, ImageUrl,
};
use base64::Engine;

pub async fn analyze_image(file_path: &str, query: &str, model: &str) -> anyhow::Result<String> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(std::fs::read(file_path)?);
    let mime = image_mime_type(file_path)?;
    let data_url = format!("data:{mime};base64,{encoded}");

    let message = ChatCompletionRequestUserMessageArgs::default()
        .content(vec![
            ChatCompletionRequestUserMessageContentPart::Text(
                ChatCompletionRequestMessageContentPartTextArgs::default()
                    .text(query)
                    .build()?,
            ),
            ChatCompletionRequestUserMessageContentPart::ImageUrl(
                ChatCompletionRequestMessageContentPartImageArgs::default()
                    .image_url(ImageUrl {
                        url: data_url,
                        detail: None,
                    })
                    .build()?,
            ),
        ])
        .build()?;
    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(vec![message.into()])
        .max_tokens(1024u32)
        .build()?;

    let client = crate::llm::client();
    let response = client.chat().create(request).await?;

    response
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
        .ok_or_else(|| anyhow::anyhow!("No content in vision response"))
}

fn image_mime_type(file_path: &str) -> anyhow::Result<&'static str> {
    let ext = Path::new(file_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_lowercase();

    match ext.as_str() {
        "jpg" | "jpeg" => Ok("image/jpeg"),
        "png" => Ok("image/png"),
        "gif" => Ok("image/gif"),
        "webp" => Ok("image/webp"),
        "bmp" => Ok("image/bmp"),
        _ => anyhow::bail!("Unsupported image type: .{}", ext),
    }
}

#[cfg(test)]
mod tests {
    use super::image_mime_type;

    #[test]
    fn every_supported_extension_maps_to_its_mime_type() {
        // MIME 类型决定了网关能否解码；映射错了会得到"模型看不懂图片"。
        assert_eq!(image_mime_type("a.png").unwrap(), "image/png");
        assert_eq!(image_mime_type("a.jpg").unwrap(), "image/jpeg");
        assert_eq!(image_mime_type("a.jpeg").unwrap(), "image/jpeg");
        assert_eq!(image_mime_type("a.gif").unwrap(), "image/gif");
        assert_eq!(image_mime_type("a.webp").unwrap(), "image/webp");
        assert_eq!(image_mime_type("a.bmp").unwrap(), "image/bmp");
    }

    #[test]
    fn extensions_are_matched_case_insensitively() {
        assert_eq!(image_mime_type("PHOTO.JPG").unwrap(), "image/jpeg");
        assert_eq!(image_mime_type("PHOTO.PnG").unwrap(), "image/png");
    }

    #[test]
    fn an_unsupported_image_extension_is_rejected() {
        let error = image_mime_type("a.tiff").unwrap_err();
        assert!(
            error.to_string().contains("Unsupported image type"),
            "{error}"
        );
        // 没有扩展名同样要拒绝，不能默认当成 png。
        assert!(image_mime_type("no-extension").is_err());
    }
}
