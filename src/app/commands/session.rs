//! 会话类命令：`/new` `/history` `/clear` `/remember`。

use crate::app::App;

/// 把当前会话提取为长期记忆。
pub async fn remember(app: &mut App) -> anyhow::Result<()> {
    let Some(memory) = &app.memory else {
        println!("long-term memory is disabled");
        return Ok(());
    };

    println!("extracting long-term memory...");
    match memory.save(&app.context.session.events).await {
        Ok(Some(id)) => println!("saved memory: {id}"),
        Ok(None) => println!("nothing saved (duplicate, empty, or extraction failed)"),
        Err(err) => println!("memory save failed: {err:#}"),
    }
    Ok(())
}
