'use client'

import { useAwareness, useText } from '@y-sweet/react'
import { useEffect, useRef } from 'react'
import * as Y from 'yjs'
import { basicSetup, EditorView } from 'codemirror'
import { keymap } from '@codemirror/view'
import { javascript } from '@codemirror/lang-javascript'
import { yCollab, yUndoManagerKeymap } from 'y-codemirror.next'
import Header from '@/components/Header'

// Size the editor and give it a background like CodeMirror 5's default theme did.
const editorTheme = EditorView.theme({
  '&': { height: '300px', backgroundColor: 'white' },
  '.cm-scroller': { overflow: 'auto' },
})

export function CodeEditor() {
  const yText = useText('text', { observe: 'none' })
  const awareness = useAwareness()
  const containerRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const parent = containerRef.current
    if (parent == null) return

    // Remote cursors are labeled from the awareness `user` field. Default it the way the
    // CodeMirror 5 binding did.
    if (awareness.getLocalState()?.user == null) {
      awareness.setLocalStateField('user', {
        name: `User: ${awareness.clientID}`,
        color: '#ffa500',
        colorLight: '#ffa50070',
      })
    }

    // Undo and redo only the local user's changes, not edits made by collaborators.
    const undoManager = new Y.UndoManager(yText)

    const view = new EditorView({
      parent,
      doc: yText.toString(),
      extensions: [
        keymap.of(yUndoManagerKeymap),
        basicSetup,
        javascript(),
        editorTheme,
        yCollab(yText, awareness, { undoManager }),
      ],
    })

    return () => {
      view.destroy()
      undoManager.destroy()
    }
  }, [awareness, yText])

  return (
    <div className="p-4 lg:p-8 space-y-4">
      <Header
        title="CodeMirror Editor"
        githubLink="https://github.com/jamsocket/y-sweet/blob/main/examples/nextjs/src/app/(demos)/code-editor"
      />
      <div ref={containerRef} />
    </div>
  )
}
