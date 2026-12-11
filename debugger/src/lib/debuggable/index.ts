export type EntityType = 'scalar' | 'list' | 'object' | 'text'

export interface DebuggableEntry {
  key: string | number
  value: Debuggable
}

export interface Debuggable {
  type(): EntityType
  typeName?(): string
  entries(): DebuggableEntry[]
  value(): unknown
  size(): number
  listen(listener: () => void): () => void

  toggleType?(): void
}
