#!/usr/bin/env bash
#
# 生成 Langfuse 本地部署的 .env
#
# ============================================================================
# 为什么密钥要生成而不是写死
# ============================================================================
#
# .env 里全是密钥：
#
#   - NEXTAUTH_SECRET   —— 会话签名，泄露等于任意伪造登录态
#   - SALT              —— 用于哈希派生，泄露会削弱密钥保护
#   - ENCRYPTION_KEY    —— 加密存储的 API key，泄露等于所有项目密钥裸奔
#   - REDIS_AUTH / POSTGRES_PASSWORD / MINIO_ROOT_PASSWORD —— 凭据
#
# 写死的"默认值"是这类部署最常见的坑：compose 文件进 git，
# 密钥跟着进 git，改掉又会让已加密的数据失效。
#
# 所以这里用 openssl 生成随机值，且 **.env 本身不入库**。
#
# ⚠️ ENCRYPTION_KEY 一旦改动，数据库里已加密的 API key 就解不开了。
#    要换密钥必须同时清空数据卷（docker compose down -v）重新初始化。
#
# ============================================================================
# 用法
# ============================================================================
#
#   ./generate-env.sh          # 生成（已存在则不覆盖）
#   ./generate-env.sh --force  # 覆盖重建（会失掉已加密的数据）
#
set -euo pipefail

cd "$(dirname "$0")"

ENV_FILE=".env"

if [[ -f "$ENV_FILE" && "${1:-}" != "--force" ]]; then
    echo "✓ $ENV_FILE 已存在，跳过生成。"
    echo "  需要重建请用：./generate-env.sh --force"
    echo "  ⚠️ 重建会让已加密的 API key 失效，需同时执行 docker compose down -v"
    exit 0
fi

# -- 生成随机值 ------------------------------------------------------------
#
# openssl rand -hex 32 → 64 位十六进制（32 字节），熵足够。
random_hex() {
    openssl rand -hex "${1:-32}"
}

# 项目 API key：pk-lf- / sk-lf- 前缀，与 Langfuse 云端格式一致，
# 这样从云端切到本地（或反之）时不用改代码里的 key 处理逻辑。
PUBLIC_KEY="pk-lf-$(random_hex 16)"
SECRET_KEY="sk-lf-$(random_hex 16)"

cat > "$ENV_FILE" <<EOF
# ============================================================================
# Langfuse 本地部署配置
#
# ⚠️ 本文件含密钥，**不要提交到 git**（.gitignore 已排除）。
# ⚠️ ENCRYPTION_KEY 改动会让已加密的 API key 失效。
# ============================================================================

# -- Langfuse 基础 --
NEXTAUTH_URL=http://localhost:3100
NEXTAUTH_SECRET=$(random_hex 32)
SALT=$(random_hex 32)
ENCRYPTION_KEY=$(random_hex 32)

# -- 首次启动自动创建的项目与用户 --
# 有了这些就不用手动点"注册"，脚本能直接拿 API key。
LANGFUSE_INIT_ORG_ID=zephyr-org
LANGFUSE_INIT_ORG_NAME=Zephyr
LANGFUSE_INIT_PROJECT_ID=zephyr-project
LANGFUSE_INIT_PROJECT_NAME=Zephyr
LANGFUSE_INIT_PROJECT_PUBLIC_KEY=${PUBLIC_KEY}
LANGFUSE_INIT_PROJECT_SECRET_KEY=${SECRET_KEY}
LANGFUSE_INIT_USER_EMAIL=admin@zephyr.local
LANGFUSE_INIT_USER_NAME=zephyr
LANGFUSE_INIT_USER_PASSWORD=$(random_hex 12)

# -- 依赖服务凭据 --
POSTGRES_PASSWORD=$(random_hex 16)
REDIS_AUTH=$(random_hex 16)
MINIO_ROOT_USER=minio
MINIO_ROOT_PASSWORD=$(random_hex 16)
CLICKHOUSE_USER=clickhouse
CLICKHOUSE_PASSWORD=$(random_hex 16)

# -- 摄入延迟（本地调试调到最小，让 span 立刻可见）--
LANGFUSE_INGESTION_QUEUE_DELAY_MS=1000
LANGFUSE_INGESTION_CLICKHOUSE_WRITE_INTERVAL_MS=1000
EOF

chmod 600 "$ENV_FILE"

echo "✓ 已生成 $ENV_FILE"
echo
echo "  项目 Public Key : ${PUBLIC_KEY}"
echo "  项目 Secret Key : ${SECRET_KEY}"
echo "  管理员账号      : admin@zephyr.local"
echo "  管理员密码      : 见 $ENV_FILE 中的 LANGFUSE_INIT_USER_PASSWORD"
echo
echo "下一步："
echo "  docker compose up -d"
echo "  open http://localhost:3100"
