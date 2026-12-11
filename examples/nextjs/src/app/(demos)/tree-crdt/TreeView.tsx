'use client'

import { useEffect, useState } from 'react'
import type { LayoutNode, Point } from './tree_layout'
import { NodeBox } from './tree_layout'
import type { YTreeNode } from './ytree'
import { ROOT_ID, YTree } from './ytree'
import { useMap } from '@y-sweet/react'
import type * as Y from 'yjs'
import Paragraph from '@/components/Paragraph'
import { Link } from '@/components/Link'
import Header from '@/components/Header'

function useDragHelper(callback: (origin: LayoutNode, target: LayoutNode) => void) {
  const [dragOrigin, setDragOrigin] = useState<LayoutNode | null>(null)
  const [dragTarget, setDragTarget] = useState<LayoutNode | null>(null)

  return {
    dragOrigin,
    dragTarget,
    mouseOver: (node: LayoutNode | null) => {
      if (dragOrigin !== null) {
        setDragTarget(node)
      } else if (node !== null) {
        setDragOrigin(node)
      }
    },
    mouseUp: () => {
      if (dragOrigin !== null && dragTarget !== null && dragOrigin !== dragTarget) {
        callback(dragOrigin, dragTarget)
      }
      setDragOrigin(null)
      setDragTarget(null)
    },
  }
}

function Arrow(props: { origin: Point; target: Point; offset?: number; animate: boolean }) {
  const length = Math.sqrt(
    (props.target.x - props.origin.x) ** 2 + (props.target.y - props.origin.y) ** 2,
  )

  if (length < (props.target.radius ?? 0)) {
    return null
  }

  const shrunkLength = 1 - (length - (props.target.radius ?? 0) - 2) / length

  const target = {
    x: props.target.x - (props.target.x - props.origin.x) * shrunkLength,
    y: props.target.y - (props.target.y - props.origin.y) * shrunkLength,
  }
  const origin = props.origin

  const path = `M ${origin.x} ${origin.y} L ${target.x} ${target.y}`

  const vector = [(origin.x - target.x) / length, (origin.y - target.y) / length]
  const perp = [-vector[1], vector[0]]

  const arrowLength = 10
  const arrowWidth = 5

  const points = [
    [target.x, target.y],
    [
      target.x + arrowLength * vector[0] + arrowWidth * perp[0],
      target.y + arrowLength * vector[1] + arrowWidth * perp[1],
    ],
    [
      target.x + arrowLength * vector[0] - arrowWidth * perp[0],
      target.y + arrowLength * vector[1] - arrowWidth * perp[1],
    ],
  ]

  const arrowPath = `M ${points[0][0]} ${points[0][1]} L ${points[1][0]} ${points[1][1]} L ${points[2][0]} ${points[2][1]} Z`

  return (
    <g>
      <path
        d={path + ' ' + arrowPath}
        stroke="black"
        fill="black"
        strokeWidth={2}
        style={{
          transition: props.animate ? 'd 0.2s' : 'none',
          animation: props.animate ? 'fadeInAnimation ease 0.2s' : 'none',
        }}
      />
    </g>
  )
}

function Tree(props: { root: YTreeNode }) {
  const { dragOrigin, dragTarget, mouseOver, mouseUp } = useDragHelper(
    (origin: LayoutNode, target: LayoutNode) => {
      origin.treeNode.reparent(target.treeNode)
    },
  )

  const [mousePosition, setMousePosition] = useState<Point | null>(null)

  const nodes = new NodeBox(props.root).getChildren()
  const height = 600
  const width = 600
  const xScale = (x: number) => x * width
  const yScale = (y: number) => y * height

  const scalePoint = (point: Point) => ({
    x: xScale(point.x),
    y: yScale(point.y),
    radius: point.radius,
  })

  let tentativeEdgePath: [Point, Point] | null = null
  if (dragOrigin !== null) {
    if (dragTarget !== null) {
      tentativeEdgePath = [scalePoint(dragOrigin), scalePoint(dragTarget)]
    } else {
      if (mousePosition && dragOrigin) {
        tentativeEdgePath = [scalePoint(dragOrigin), mousePosition]
      }
    }
  }

  return (
    <svg
      style={{ width, height }}
      onMouseUp={mouseUp}
      onMouseMove={(e) => {
        if (e.buttons === 1) {
          const rect = e.currentTarget.getBoundingClientRect()
          const x = e.clientX - rect.left
          const y = e.clientY - rect.top

          setMousePosition({ x, y })
        }
      }}
    >
      {nodes.map(
        (node) =>
          node.parent && (
            <Arrow
              key={node.treeNode.id()}
              origin={scalePoint(node)}
              target={scalePoint(node.parent)}
              animate={true}
            />
          ),
      )}

      {tentativeEdgePath && (
        <Arrow origin={tentativeEdgePath[0]} target={tentativeEdgePath[1]} animate={false} />
      )}

      {nodes.map((node) => (
        <g
          className="select-none"
          key={node.treeNode.id()}
          style={{
            transform: `translate(${xScale(node.x)}px, ${yScale(node.y)}px)`,
            transition: 'transform 0.2s',
            animation: 'fadeInAnimation ease 0.2s',
          }}
          onMouseMove={(e) => {
            if (e.buttons === 1) {
              mouseOver(node)
            }
          }}
          onMouseOut={() => mouseOver(null)}
          onDoubleClick={() => {
            node.treeNode.addChild()
          }}
        >
          <circle
            r={node.radius}
            fill={node.treeNode.color()}
            stroke={node === dragOrigin || node === dragTarget ? 'white' : 'black'}
            strokeWidth={2}
          />
          <text
            textAnchor="middle"
            dominantBaseline="middle"
            style={{ fontSize: 12, userSelect: 'none', fontFamily: 'monospace' }}
          >
            {node.treeNode.id() === ROOT_ID ? 'root' : node.treeNode.id()}
          </text>
        </g>
      ))}
    </svg>
  )
}

export function TreeView() {
  const [tree, setTree] = useState<YTreeNode | null>(null)
  const [_, bumpTreeVersion] = useState(0)
  const treeMap = useMap<Y.Map<unknown>>('tree')

  useEffect(() => {
    const tree = new YTree(treeMap)
    tree.setOnChange(() => {
      bumpTreeVersion((v) => v + 1)
    })
    const root = tree.root()

    // The tree wraps a Y.Map, so it can only be built once the map is available.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setTree(root)

    return () => {
      tree.setOnChange(undefined)
    }
  }, [treeMap])

  return (
    <div className="p-4 sm:p-8 space-y-3">
      <Header
        title="Tree CRDT"
        githubLink="https://github.com/jamsocket/y-sweet/tree/main/examples/nextjs/src/app/(demos)/tree-crdt"
      />

      <Paragraph>
        This is a variation of Evan Wallace’s{' '}
        <Link href="https://madebyevan.com/algos/crdt-mutable-tree-hierarchy/">
          Mutable Tree Hierarchy CRDT
        </Link>{' '}
        on top of Yjs. Double-click a node to add a child; drag a node to another node to reparent
        it.
      </Paragraph>
      {tree && <Tree root={tree} />}
    </div>
  )
}
