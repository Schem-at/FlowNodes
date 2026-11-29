use gpui_graph::{
    CommandStack, CubicBezier, EdgeId, FrameId, FrameNode, GraphCommand, GraphEdge, GraphHooks,
    GraphNode, GraphState, NodeId, NodeKind, PortDirection, PortEndpoint, PortId, PortSpec, Rect,
    SectionRow, Vec2, Viewport,
};
use std::sync::Arc;

#[test]
fn viewport_transform_zoom_focal_and_culling() {
    let mut vp = Viewport::default();
    let world = Vec2::new(320.0, -140.0);
    let screen = vp.world_to_screen(world);
    let back = vp.screen_to_world(screen);
    assert!((back.x - world.x).abs() < 1e-4);
    assert!((back.y - world.y).abs() < 1e-4);

    // Zooming around a focal point keeps the world coordinate under that focal point fixed.
    let focal = Vec2::new(400.0, 260.0);
    let world_before = vp.screen_to_world(focal);
    vp.zoom_at(focal, 1.5);
    let world_after = vp.screen_to_world(focal);
    assert!((world_before.x - world_after.x).abs() < 1e-3);
    assert!((world_before.y - world_after.y).abs() < 1e-3);

    // Viewport culling checks
    let visible = vp.visible_world_rect(800.0, 600.0);
    assert!(visible.contains_point(world_after));
    assert!(!visible.intersects(Rect::new(50_000.0, 50_000.0, 100.0, 100.0)));

    // Snap to grid
    assert_eq!(Vec2::new(33.0, -49.0).snap(20.0), Vec2::new(40.0, -40.0));
}

#[test]
fn cubic_bezier_hit_test_and_wire_cut_intersection() {
    let curve = CubicBezier::wire(Vec2::new(0.0, 100.0), Vec2::new(300.0, 200.0));
    let mid = curve.eval(0.5);
    assert!(curve.distance_to_point(mid, 24) < 0.5);
    assert!(curve.distance_to_point(Vec2::new(150.0, 400.0), 24) > 100.0);

    // Vertical scissor stroke cutting right across midpoint
    assert!(curve.intersects_segment(
        Vec2::new(mid.x, mid.y - 40.0),
        Vec2::new(mid.x, mid.y + 40.0),
        24
    ));
    // Stroke far away does not intersect
    assert!(!curve.intersects_segment(
        Vec2::new(0.0, 500.0),
        Vec2::new(300.0, 500.0),
        24
    ));
}

#[test]
fn undo_redo_nodes_edges_and_cascading_delete() {
    let mut g = GraphState::new();
    let mut stack = CommandStack::default();

    let mut a = GraphNode::standard("a", "Input", Vec2::new(0.0, 0.0));
    a.outputs.push(PortSpec::output("out", "val"));
    let mut b = GraphNode::standard("b", "Output", Vec2::new(320.0, 0.0));
    b.inputs.push(PortSpec::input("in", "val"));

    stack.execute(GraphCommand::AddNode { node: a }, &mut g);
    stack.execute(GraphCommand::AddNode { node: b }, &mut g);
    let edge = GraphEdge::new(
        EdgeId::new("e1"),
        PortEndpoint::new("a", "out"),
        PortEndpoint::new("b", "in"),
    );
    stack.execute(GraphCommand::AddEdge { edge }, &mut g);
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.edges.len(), 1);

    // Move node A and undo/redo
    stack.execute(
        GraphCommand::MoveNodes {
            moves: vec![(NodeId::new("a"), Vec2::new(0.0, 0.0), Vec2::new(80.0, 40.0))],
        },
        &mut g,
    );
    assert_eq!(g.nodes[&NodeId::new("a")].position, Vec2::new(80.0, 40.0));
    assert!(stack.undo(&mut g));
    assert_eq!(g.nodes[&NodeId::new("a")].position, Vec2::new(0.0, 0.0));
    assert!(stack.redo(&mut g));
    assert_eq!(g.nodes[&NodeId::new("a")].position, Vec2::new(80.0, 40.0));

    // Delete node A cascades connected edge e1, and undo restores both!
    g.selection.select_only_node(NodeId::new("a"));
    let del_cmd = CommandStack::build_delete_selection(&g).unwrap();
    stack.execute(del_cmd, &mut g);
    assert_eq!(g.nodes.len(), 1);
    assert_eq!(g.edges.len(), 0);

    assert!(stack.undo(&mut g));
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.edges.len(), 1);
}

#[test]
fn can_connect_hook_and_cycle_detection() {
    let mut g = GraphState::new();
    let mut n1 = GraphNode::standard("n1", "N1", Vec2::new(0.0, 0.0));
    n1.outputs
        .push(PortSpec::output("out", "num").with_type("number", 0x6e9bc2ff));
    let mut n2 = GraphNode::standard("n2", "N2", Vec2::new(300.0, 0.0));
    n2.inputs
        .push(PortSpec::input("in", "str").with_type("string", 0x6ba382ff));
    n2.outputs
        .push(PortSpec::output("out", "str").with_type("string", 0x6ba382ff));
    g.add_node(n1);
    g.add_node(n2);

    let hooks = GraphHooks {
        can_connect: Some(Arc::new(|graph, src, dst| {
            let s_node = graph.nodes.get(&src.node).unwrap();
            let d_node = graph.nodes.get(&dst.node).unwrap();
            let (sp, _) = s_node.find_port(PortDirection::Output, &src.port).unwrap();
            let (dp, _) = d_node.find_port(PortDirection::Input, &dst.port).unwrap();
            if sp.type_tag != dp.type_tag {
                return Err(format!("{} != {}", sp.type_tag, dp.type_tag));
            }
            if graph.would_create_cycle(&src.node, &dst.node) {
                return Err("cycle".to_owned());
            }
            Ok(())
        })),
        ..Default::default()
    };

    // Self-connection rejected
    assert!(
        hooks
            .can_connect(
                &g,
                &PortEndpoint::new("n1", "out"),
                &PortEndpoint::new("n1", "out")
            )
            .is_err()
    );
    // Type mismatch rejected
    assert!(
        hooks
            .can_connect(
                &g,
                &PortEndpoint::new("n1", "out"),
                &PortEndpoint::new("n2", "in")
            )
            .is_err()
    );

    // Cycle detection across n1 -> n2 -> n1
    g.add_edge(GraphEdge::new(
        "e1",
        PortEndpoint::new("n1", "out"),
        PortEndpoint::new("n2", "in"),
    ));
    assert!(g.would_create_cycle(&NodeId::new("n2"), &NodeId::new("n1")));
    assert!(!g.would_create_cycle(&NodeId::new("n1"), &NodeId::new("n2")));
}

#[test]
fn frames_reroutes_and_collapsible_section_cards() {
    let mut g = GraphState::new();
    let mut stack = CommandStack::default();

    // Multi-row section card with per-row ports + optional header port (emitObject)
    let section = GraphNode {
        id: NodeId::new("sec_1"),
        title: "Settings".to_owned(),
        position: Vec2::new(40.0, 60.0),
        width: 260.0,
        kind: NodeKind::Section {
            description: Some("Group parameters".to_owned()),
            collapsed: false,
            accent_rgba: Some(0x6e9bc2ff),
            header_port: Some(PortSpec::output("section", "{ }").with_type("object", 0xb8a45cff)),
            rows: vec![
                SectionRow {
                    id: "count".to_owned(),
                    label: "Blocks".to_owned(),
                    value_preview: Some("12".to_owned()),
                    type_badge: Some("int".to_owned()),
                    input_port: None,
                    output_port: Some(PortSpec::output("count", "Blocks")),
                },
                SectionRow {
                    id: "timeMs".to_owned(),
                    label: "Time".to_owned(),
                    value_preview: Some("400".to_owned()),
                    type_badge: Some("int".to_owned()),
                    input_port: None,
                    output_port: Some(PortSpec::output("timeMs", "Time")),
                },
            ],
        },
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: gpui_graph::NodeStatus::Ok,
        status_ms: Some(1.5),
        dimmed: false,
    };
    let expanded_h = section.computed_height();
    let (_, row1_pos) = section
        .find_port(PortDirection::Output, &PortId::new("count"))
        .unwrap();
    let (_, row2_pos) = section
        .find_port(PortDirection::Output, &PortId::new("timeMs"))
        .unwrap();
    let (_, hdr_pos) = section
        .find_port(PortDirection::Output, &PortId::new("section"))
        .unwrap();
    assert!(row2_pos.y > row1_pos.y);
    assert!(row1_pos.y > hdr_pos.y);

    g.add_node(section);

    // Collapsing section shrinks height and docks row ports cleanly onto header y
    stack.execute(
        GraphCommand::ToggleSectionCollapsed {
            node_id: NodeId::new("sec_1"),
            collapsed: true,
        },
        &mut g,
    );
    let collapsed = &g.nodes[&NodeId::new("sec_1")];
    assert!(collapsed.computed_height() < expanded_h);
    let (_, c_row1) = collapsed
        .find_port(PortDirection::Output, &PortId::new("count"))
        .unwrap();
    assert!((c_row1.y - hdr_pos.y).abs() < 1e-4);

    // Frame contains section card
    let frame = FrameNode::new(FrameId::new("f1"), "Inputs", Rect::new(0.0, 0.0, 360.0, 300.0));
    g.add_frame(frame);
    assert_eq!(g.nodes_inside_frame(&FrameId::new("f1")), vec![NodeId::new("sec_1")]);

    // Insert Reroute dot splitting an edge and verify undo restores original edge
    let mut dst = GraphNode::standard("dst", "Target", Vec2::new(480.0, 80.0));
    dst.inputs.push(PortSpec::input("count", "count"));
    g.add_node(dst);
    g.add_edge(GraphEdge::new(
        "e_sec_dst",
        PortEndpoint::new("sec_1", "count"),
        PortEndpoint::new("dst", "count"),
    ));
    let (reroute_id, cmd) = CommandStack::build_insert_reroute_on_edge(
        &g,
        &EdgeId::new("e_sec_dst"),
        Vec2::new(380.0, 90.0),
    )
    .unwrap();
    stack.execute(cmd, &mut g);
    assert!(g.nodes.contains_key(&reroute_id));
    assert_eq!(g.edges.len(), 2);

    assert!(stack.undo(&mut g));
    assert!(!g.nodes.contains_key(&reroute_id));
    assert_eq!(g.edges.len(), 1);
    assert!(g.edges.contains_key(&EdgeId::new("e_sec_dst")));
}

#[test]
fn copy_paste_remaps_ids_and_internal_edges() {
    let mut g = GraphState::new();
    let mut a = GraphNode::standard("a", "A", Vec2::new(0.0, 0.0));
    a.outputs.push(PortSpec::output("out", "out"));
    let mut b = GraphNode::standard("b", "B", Vec2::new(280.0, 0.0));
    b.inputs.push(PortSpec::input("in", "in"));
    g.add_node(a);
    g.add_node(b);
    g.add_edge(GraphEdge::new(
        "e1",
        PortEndpoint::new("a", "out"),
        PortEndpoint::new("b", "in"),
    ));

    g.selection.nodes.insert(NodeId::new("a"));
    g.selection.nodes.insert(NodeId::new("b"));
    let clip = g.serialize_selection_default().unwrap();
    let pasted = g.paste_default(&clip, Vec2::new(50.0, 50.0)).unwrap();
    assert_eq!(pasted.len(), 2);
    assert_eq!(g.nodes.len(), 4);
    assert_eq!(g.edges.len(), 2);
    // Pasted nodes were offset cleanly
    for id in &pasted {
        assert!(g.selection.nodes.contains(id));
    }
}

#[test]
fn interactive_body_isolation_and_resizable_node_undo() {
    let mut g = GraphState::new();
    let mut stack = CommandStack::default();

    let mut node = GraphNode::standard("preview", "Preview", Vec2::new(100.0, 100.0));
    node.kind = NodeKind::Standard {
        subtitle: None,
        badge: Some("preview".to_owned()),
        accent_rgba: None,
        body_height: 160.0,
        body_interactive: true,
        resizable: true,
    };
    assert!(node.interactive_body_rect().is_some());
    assert!(node.resize_handle_rect().is_some());
    let body_r = node.interactive_body_rect().unwrap();
    assert!(body_r.contains_point(Vec2::new(150.0, 180.0)));
    assert!(!body_r.contains_point(Vec2::new(150.0, 110.0))); // header is outside interactive body

    g.add_node(node);
    stack.execute(
        GraphCommand::ResizeNode {
            node_id: NodeId::new("preview"),
            old_width: 240.0,
            old_body_height: 160.0,
            new_width: 360.0,
            new_body_height: 240.0,
        },
        &mut g,
    );
    assert_eq!(g.nodes[&NodeId::new("preview")].width, 360.0);
    assert!(stack.undo(&mut g));
    assert_eq!(g.nodes[&NodeId::new("preview")].width, 240.0);
}
