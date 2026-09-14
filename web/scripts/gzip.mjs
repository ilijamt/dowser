// Writes a .gz next to each text file of the build; dowserd serves it to browsers that
// accept gzip (ServeDir::precompressed_gzip), so the Deck never compresses per request.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { gzipSync, constants } from 'node:zlib'

const dir = process.argv[2] ?? '../dist/web'
for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
  if (!entry.isFile() || !/\.(js|css|html|svg|json)$/.test(entry.name)) continue
  const path = join(entry.parentPath, entry.name)
  const gz = gzipSync(readFileSync(path), { level: constants.Z_BEST_COMPRESSION })
  writeFileSync(`${path}.gz`, gz)
}
