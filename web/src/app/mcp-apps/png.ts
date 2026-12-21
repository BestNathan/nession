import type { SessionSnapshot } from '@/product/session/observationTypes'

export function validPng(data: string, descriptor: Pick<NonNullable<SessionSnapshot['image']>, 'byte_length' | 'width_px' | 'height_px'>, maxEncoded = 2_796_204): boolean {
  if (data.length > maxEncoded || !/^[A-Za-z0-9+/]+={0,2}$/.test(data)) {
    return false
  }
  try {
    const decoded = atob(data)
    if (decoded.length !== descriptor.byte_length || decoded.slice(0, 8) !== '\x89PNG\r\n\x1a\n') {
      return false
    }
    const header = new DataView(Uint8Array.from(decoded.slice(16, 24), char => char.charCodeAt(0)).buffer)
    return header.getUint32(0) === descriptor.width_px && header.getUint32(4) === descriptor.height_px
  } catch {
    return false
  }
}
