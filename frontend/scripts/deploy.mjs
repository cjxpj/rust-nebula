import { spawn, execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')

if (!process.env.CLOUDFLARE_API_TOKEN) {
  try {
    const out = execFileSync('reg', ['query', 'HKCU\\Environment', '/v', 'CLOUDFLARE_API_TOKEN'], {
      encoding: 'utf8',
      windowsHide: true,
    })
    const m = out.match(/CLOUDFLARE_API_TOKEN\s+REG_SZ\s+(\S+)/)
    if (m) process.env.CLOUDFLARE_API_TOKEN = m[1].trim()
  } catch {
  }
}

if (!process.env.CLOUDFLARE_API_TOKEN) {
  console.error('[deploy] 缺少环境变量 CLOUDFLARE_API_TOKEN,请先设置后再运行')
  process.exit(1)
}

const cmd = 'npx wrangler pages deploy dist --project-name nebulaopui'
const child = spawn(cmd, { stdio: 'inherit', shell: true, cwd: root, env: process.env })
child.on('exit', (code) => process.exit(code ?? 1))
