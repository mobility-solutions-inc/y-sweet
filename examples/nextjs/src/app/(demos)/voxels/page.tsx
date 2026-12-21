import { YDocProvider } from '@y-sweet/react'
import { randomId } from '@/lib/utils'
import { VoxelEditor } from './VoxelEditor'

export default async function Home({ searchParams }: { searchParams: Promise<{ doc?: string }> }) {
  const { doc } = await searchParams
  const docId = doc ?? randomId()
  return (
    <YDocProvider docId={docId} setQueryParam="doc" authEndpoint="/api/auth" offlineSupport={true}>
      <VoxelEditor />
    </YDocProvider>
  )
}
