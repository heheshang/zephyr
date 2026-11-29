use std::path::PathBuf;

use crate::{
    constant::HUGGING_FACE_TOKEN_NAME,
    gaia::model::{GaiaRow, HfFile, HfResponse},
};

pub async fn load_gaia_dataset() -> anyhow::Result<Vec<GaiaRow>> {
    let token = std::env::var(HUGGING_FACE_TOKEN_NAME)?;

    let mut all_rows = Vec::new();

    let client = reqwest::Client::new();
    let mut offset = 0usize;
    const PAGE_SIZE: usize = 100;

    loop {
        let response = client
            .get("https://datasets-server.huggingface.co/rows")
            .query(&[
                ("dataset", "gaia-benchmark/GAIA"),
                ("config", "2023_all"),
                ("split", "validation"),
                ("offset", &offset.to_string()),
                ("length", &PAGE_SIZE.to_string()),
            ])
            .bearer_auth(token.clone())
            .send()
            .await?
            .json::<HfResponse>()
            .await?;
        let count = response.rows.len();
        all_rows.extend(response.rows.into_iter().map(|r| r.row));
        if count < PAGE_SIZE {
            break;
        }
        offset += PAGE_SIZE;
    }

    Ok(all_rows)
}

pub fn get_cache_dir() -> anyhow::Result<PathBuf> {
    let project_root = std::env::current_dir()?;
    Ok(project_root.join("gaia_cache"))
}

pub async fn download_gaia_dataset_attachments() -> anyhow::Result<()> {
    let token = std::env::var(HUGGING_FACE_TOKEN_NAME)?;

    let client = reqwest::Client::new();
    let files = client
        .get("https://huggingface.co/api/datasets/gaia-benchmark/GAIA/tree/main/2023/validation")
        .query(&[("recursive", "true")])
        .bearer_auth(&token)
        .send()
        .await?
        .json::<Vec<HfFile>>()
        .await?;

    println!("{} files to download", files.len());

    let cache_dir = get_cache_dir()?;

    for file in files.iter() {
        let local_file_path = cache_dir.join(&file.path);
        if let Some(parent) = local_file_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        if local_file_path.exists() {
            println!("Already exists: {}", local_file_path.display());
            continue;
        }

        let url = format!(
            "https://huggingface.co/datasets/gaia-benchmark/GAIA/resolve/main/{}",
            file.path
        );

        let bytes = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await?
            .bytes()
            .await?;

        tokio::fs::write(&local_file_path, bytes).await?;
        println!("Downloaded: {}", local_file_path.display());
    }

    Ok(())
}
