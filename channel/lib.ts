// Pure logic kept apart from server.ts so it can be tested.
// chunk() is taken unchanged from Bakhtarian/Claude-Matrix-Channel (Apache-2.0).

import { basename } from 'node:path'

export type Session = {
  name: string
  roomId?: string
  userId?: string
  deviceId?: string
  accessToken?: string
}

export function chunk(text: string, limit: number, mode: 'length' | 'newline'): string[] {
  if (text.length <= limit) return [text]
  const out: string[] = []
  let rest = text
  while (rest.length > limit) {
    let cut = limit
    if (mode === 'newline') {
      const para = rest.lastIndexOf('\n\n', limit)
      const line = rest.lastIndexOf('\n', limit)
      const space = rest.lastIndexOf(' ', limit)
      cut = para > limit / 2 ? para : line > limit / 2 ? line : space > 0 ? space : limit
    }
    out.push(rest.slice(0, cut))
    rest = rest.slice(cut).replace(/^\n+/, '')
  }
  if (rest) out.push(rest)
  return out
}

/** Session name: explicit override, else the folder Claude Code was started in. */
export function sessionName(cwd: string, override?: string): string {
  const raw = (override?.trim() || basename(cwd) || 'claude').toLowerCase()
  return raw.replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '') || 'claude'
}

/** Only the owner, only in this session's own room. */
export function isAllowed(sender: string, roomId: string, owner: string, session: Session): boolean {
  return !!session.roomId && roomId === session.roomId && sender === owner
}

/** Parses a permission verdict like "y abcde" or "no abcde". */
export function parseVerdict(body: string): { behavior: 'allow' | 'deny'; requestId: string } | null {
  const m = body.match(/^\s*(y|yes|si|sí|n|no)\s+([a-km-z]{5})\s*$/i)
  if (!m) return null
  const v = m[1].toLowerCase()
  return { behavior: v === 'n' || v === 'no' ? 'deny' : 'allow', requestId: m[2].toLowerCase() }
}
