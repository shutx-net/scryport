package scryport

import "base:runtime"
import "core:strings"

when SCRYPORT_ADAPTER {

	// What a request asks of the scene walk.
	Scene_Mode :: enum {
		Tree, // Scene.getTree
		Node, // Scene.getNode
	}

	// A node whose children are being (or may be) emitted.
	@(private)
	Open :: struct {
		id:       string, // the application's string until `owned`
		owned:    bool, // `id` is a copy that outlives the application's string
		dist:     int, // distance from the origin (the root node is 0); -1: outside the region
		out_idx:  int, // index into the output, -1 when the node is not returned
		hint:     int, // the application's child count, -1 unknown
		counting: bool, // direct children are counted into the node's child_count
	}

	// A returned node. Strings are copies owned by the builder's allocator.
	@(private)
	Out_Node :: struct {
		id:          string,
		kind:        string,
		parent:      string,
		has_parent:  bool,
		label:       string,
		has_label:   bool,
		visible:     bool,
		bounds:      Rect,
		has_bounds:  bool,
		child_count: int,
		props:       string, // marshalled JSON, "" when the node has none
	}

	// Handed to the application's scene procedure. It applies root, depth, limit, type and label
	// itself and only marshals the props of nodes that are returned.
	Scene_Builder :: struct {
		alloc:        runtime.Allocator,
		mode:         Scene_Mode,
		root:         string,
		has_root:     bool,
		find_id:      string,
		depth:        int, // 0: no limit
		limit:        int, // 0: no limit
		type_filter:  string,
		has_type:     bool,
		label_filter: string,
		has_label:    bool,
		out:          [dynamic]Out_Node,
		stack:        [dynamic]Open,
		last:         Open,
		have_last:    bool,
		found:        bool, // the root (or the node asked for) was seen
		truncated:    bool,
		done:         bool,
		failed:       bool, // props could not be marshalled
	}

	@(private)
	builder_make :: proc(alloc: runtime.Allocator) -> Scene_Builder {
		return Scene_Builder {
			alloc = alloc,
			out = make([dynamic]Out_Node, 0, 16, alloc),
			stack = make([dynamic]Open, 0, 16, alloc),
		}
	}

	@(private)
	builder_node :: proc(
		b: ^Scene_Builder,
		id: string,
		kind: string,
		label: Maybe(string),
		visible: bool,
		bounds: Maybe(Rect),
		props: any,
		children: int,
	) -> bool {
		if b.done {
			return false
		}
		top: ^Open
		if len(b.stack) > 0 {
			top = &b.stack[len(b.stack) - 1]
		}

		// Where is this node, relative to the origin of the walk?
		dist := -1
		switch b.mode {
		case .Node:
			if id == b.find_id {
				b.found = true
				dist = 0
			}
		case .Tree:
			if !b.has_root {
				// The origin is a virtual top node: top-level nodes are at distance 1.
				if top == nil {
					dist = 1
				} else if top.dist >= 0 {
					dist = top.dist + 1
				}
			} else if !b.found {
				if id == b.root {
					b.found = true
					dist = 0
				}
			} else if top != nil && top.dist >= 0 {
				dist = top.dist + 1
			} else {
				// The walk left the subtree of the root: nothing more can match.
				b.done = true
				return false
			}
		}

		// A direct child of a node at the depth limit is only counted.
		if top != nil && top.counting && top.out_idx >= 0 {
			b.out[top.out_idx].child_count += 1
		}

		considered := dist >= 0 && (b.depth == 0 || dist <= b.depth)
		matched := considered
		if matched && b.mode == .Tree {
			if b.has_type && kind != b.type_filter {
				matched = false
			}
			if matched && b.has_label {
				text, has := label.?
				matched = has && strings.contains(text, b.label_filter)
			}
		}

		open := Open {
			id      = id,
			dist    = dist,
			out_idx = -1,
			hint    = children,
		}
		if considered {
			open.id = strings.clone(id, b.alloc)
			open.owned = true
		}
		if matched {
			if b.limit > 0 && len(b.out) >= b.limit {
				// A further node matched but is not returned.
				b.truncated = true
				b.done = true
				return false
			}
			out := Out_Node {
				id      = open.id,
				kind    = strings.clone(kind, b.alloc),
				visible = visible,
			}
			if top != nil {
				out.parent = top.id
				out.has_parent = true
			}
			if text, has := label.?; has {
				out.label = strings.clone(text, b.alloc)
				out.has_label = true
			}
			if rect, has := bounds.?; has {
				out.bounds = rect
				out.has_bounds = true
			}
			if props != nil {
				data, ok := marshal_any(props, b.alloc)
				if !ok {
					b.failed = true
					b.done = true
					return false
				}
				if len(data) > 0 && string(data) != "null" {
					out.props = string(data)
				}
			}
			at_limit := b.mode == .Tree && b.depth > 0 && dist == b.depth
			if at_limit && children > 0 {
				out.child_count = children
			}
			open.counting = at_limit && children < 0
			append(&b.out, out)
			open.out_idx = len(b.out) - 1
		}
		b.last = open
		b.have_last = true
		if b.mode == .Node && b.found {
			b.done = true
		}
		return !b.done
	}

	@(private)
	builder_begin_children :: proc(b: ^Scene_Builder) {
		if b.have_last {
			// The parent's id is needed by its children, which come after the application's string
			// may have gone away.
			if !b.last.owned {
				b.last.id = strings.clone(b.last.id, b.alloc)
				b.last.owned = true
			}
			append(&b.stack, b.last)
		} else {
			// Misuse (no node to attach to): everything below is outside the region.
			append(&b.stack, Open{dist = -1, out_idx = -1, hint = -1})
		}
		b.have_last = false
	}

	@(private)
	builder_end_children :: proc(b: ^Scene_Builder) {
		if len(b.stack) > 0 {
			pop(&b.stack)
		}
		b.have_last = false
	}

	@(private)
	builder_skip_children :: proc(b: ^Scene_Builder) -> bool {
		if b.done {
			return true
		}
		if !b.have_last {
			return false
		}
		last := b.last
		if last.dist < 0 {
			return false // the root may be further down
		}
		if b.depth > 0 && last.dist >= b.depth {
			if last.dist > b.depth {
				return true
			}
			// At the limit: only the count of the children is needed, and only for returned nodes.
			return last.out_idx < 0 || last.hint >= 0
		}
		return false
	}

	@(private)
	write_out_node :: proc(sb: ^strings.Builder, n: ^Out_Node) {
		strings.write_string(sb, `{"id":`)
		write_json_string(sb, n.id)
		strings.write_string(sb, `,"type":`)
		write_json_string(sb, n.kind)
		strings.write_string(sb, `,"parent":`)
		if n.has_parent {
			write_json_string(sb, n.parent)
		} else {
			strings.write_string(sb, "null")
		}
		if n.has_label {
			strings.write_string(sb, `,"label":`)
			write_json_string(sb, n.label)
		}
		strings.write_string(sb, `,"visible":`)
		strings.write_string(sb, "true" if n.visible else "false")
		if n.has_bounds {
			strings.write_string(sb, `,"bounds":{"x":`)
			strings.write_int(sb, int(n.bounds.x))
			strings.write_string(sb, `,"y":`)
			strings.write_int(sb, int(n.bounds.y))
			strings.write_string(sb, `,"width":`)
			strings.write_int(sb, int(n.bounds.width))
			strings.write_string(sb, `,"height":`)
			strings.write_int(sb, int(n.bounds.height))
			strings.write_byte(sb, '}')
		}
		if n.child_count > 0 {
			strings.write_string(sb, `,"child_count":`)
			strings.write_int(sb, n.child_count)
		}
		if len(n.props) > 0 {
			strings.write_string(sb, `,"props":`)
			strings.write_string(sb, n.props)
		}
		strings.write_byte(sb, '}')
	}

} else {

	// Disabled build: no code. The type stays so that `Scene_Proc` can be declared.
	Scene_Builder :: struct {}

	// Constants only (no symbols); they keep the imports used for -vet-unused-imports.
	_ :: runtime.Allocator
	_ :: strings.Builder

}
