/** The images Claude takes. */
const TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp']
/** Claude sees no more than this of the longer side. */
const MAX_EDGE = 2576
const MAX_IMAGE = 1024 * 1024
/** About 64k tokens. */
const MAX_TEXT = 256 * 1024
/** The server takes 4 MB with what is around the files. */
const MAX_ALL = 3.9 * 1024 * 1024

/** Reads a file as the block of a prompt that Claude takes: an image, or a document with its text. */
export async function readFile(file) {
  const isImage = file.type.startsWith('image/') && file.type !== 'image/svg+xml'
  return isImage ? readImage(file) : readText(file)
}

export function tooLarge(files) {
  return new Blob([JSON.stringify(files)]).size > MAX_ALL
}

/** The address of a file that is shown as an image. An SVG can't run scripts in one. */
export function imageUrl({ type, title, source: { media_type: mediaType, data } }) {
  if (type === 'image') return `data:${mediaType};base64,${data}`
  if (/\.svg$/i.test(title)) return `data:image/svg+xml,${encodeURIComponent(data)}`
}

async function readText(file) {
  if (file.size > MAX_TEXT) {
    throw new Error(`${file.name} is larger than 256 KB. Give Claude its path instead`)
  }
  const bytes = await file.arrayBuffer()
  let data
  try {
    data = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  } catch {
    // Told below
  }
  if (data === undefined || data.includes('\0')) throw new Error(`${file.name} is neither an image nor a text`)
  if (!data.trim()) throw new Error(`${file.name} is empty`)
  return { type: 'document', title: file.name, source: { type: 'text', media_type: 'text/plain', data } }
}

/** Scales an image down and compresses it only if it is too large. */
async function readImage(file) {
  const bitmap = await createImageBitmap(file).catch(() => {
    throw new Error(`${file.name} is not an image that can be read`)
  })
  const edge = Math.max(bitmap.width, bitmap.height)
  const fits = TYPES.includes(file.type) && edge <= MAX_EDGE && file.size <= MAX_IMAGE
  const blob = fits ? file : await scale(bitmap, Math.min(1, MAX_EDGE / edge))
  return { type: 'image', source: { type: 'base64', media_type: blob.type, data: await base64(blob) } }
}

/** A PNG keeps text sharp, so JPEG is only for those that stay large, such as photos. */
async function scale(bitmap, by) {
  const width = Math.max(Math.round(bitmap.width * by), 1)
  const height = Math.max(Math.round(bitmap.height * by), 1)
  const canvas = new OffscreenCanvas(width, height)
  const context = canvas.getContext('2d')
  context.imageSmoothingQuality = 'high'
  context.drawImage(bitmap, 0, 0, width, height)
  const png = await canvas.convertToBlob()
  if (png.size <= MAX_IMAGE) return png
  // JPEG has no transparency, and would show it as black
  context.globalCompositeOperation = 'destination-over'
  context.fillStyle = '#fff'
  context.fillRect(0, 0, width, height)
  return canvas.convertToBlob({ type: 'image/jpeg', quality: 0.9 })
}

function base64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(reader.result.split(',')[1])
    reader.onerror = () => reject(reader.error)
    reader.readAsDataURL(blob)
  })
}
