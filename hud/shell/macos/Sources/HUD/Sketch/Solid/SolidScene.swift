import AppKit
import Metal
import SceneKit

/// Draws one model's bodies with SceneKit, on clear ground, for the board to lay under its marks.
@MainActor
final class SolidScene {
    private final class Body {
        let surface = SCNMaterial()
        let section = SCNMaterial()
        let line = SCNMaterial()
        var nodes: [SCNNode] = []
        var lines: [SCNNode] = []
        var tips: [SCNNode] = []
        var halos: [SCNNode] = []
        var cut: Float = -1
        var finish: SolidFinish?
        var lift: (from: Float, size: Float) = (0, 1)
        var painted: [CGFloat] = []
        let index: Int

        init(_ index: Int) { self.index = index }

        var materials: [SCNMaterial] { [surface, section, line] }
    }

    private let scene = SCNScene()
    private let eye = SCNNode()
    private let stage = SCNNode()
    private let stageLine = SCNMaterial()
    private let stageGlow = SCNMaterial()
    private let renderer: SCNRenderer
    private var bodies: [Int: Body] = [:]
    private var model: SolidModel
    /// Patches by the ball they are painted on.
    private var patches: [Int: [Int]] = [:]
    /// The lights that go with the eye, with their full strength.
    private var lamps: [(light: SCNLight, strength: CGFloat)] = []
    private var warming: DispatchGroup?
    private let sun = SCNLight()
    private let sunNode = SCNNode()
    private static let ambience: CGFloat = 1.75

    init?(_ model: SolidModel, device: MTLDevice) {
        self.model = model
        renderer = SCNRenderer(device: device, options: nil)
        findPatches()
        renderer.scene = scene
        renderer.pointOfView = eye
        renderer.isJitteringEnabled = false
        scene.background.contents = nil
        scene.lightingEnvironment.contents = SolidShading.surroundings
        scene.lightingEnvironment.intensity = Self.ambience
        setUpEye()
        setUpStage()
        scene.rootNode.addChildNode(eye)
        scene.rootNode.addChildNode(stage)
    }

    private func setUpEye() {
        let camera = SCNCamera()
        camera.projectionDirection = .vertical
        camera.fieldOfView = CGFloat(2 * atan(SolidCamera.slope) * 180 / .pi)
        eye.camera = camera
        // Lights go with the eye, so a model is as well lit from behind as from the front.
        func light(_ type: SCNLight.LightType, _ color: SIMD3<Float>, _ strength: CGFloat, from: SIMD3<Float>) -> SCNLight {
            let light = SCNLight()
            light.type = type
            light.color = color.nsColor
            light.intensity = strength
            let node = SCNNode()
            node.light = light
            node.simdOrientation = simd_quatf(from: SIMD3(0, 0, -1), to: normalize(-from))
            eye.addChildNode(node)
            lamps.append((light, strength))
            return light
        }
        let key = light(.directional, SIMD3(1, 0.95, 0.86), 820, from: SIMD3(-0.6, 0.9, 0.75))
        key.castsShadow = true
        key.shadowMode = .forward
        key.shadowMapSize = CGSize(width: 2048, height: 2048)
        key.shadowSampleCount = 12
        key.shadowRadius = 5
        key.shadowColor = NSColor(white: 0, alpha: 0.6)
        key.automaticallyAdjustsShadowProjection = true
        _ = light(.directional, SIMD3(1, 0.74, 0.3), 620, from: SIMD3(0.9, 0.35, -0.9))
        _ = light(.directional, SIMD3(0.62, 0.74, 1), 220, from: SIMD3(0.9, 0.1, 0.5))
        sun.type = .directional
        sun.color = SIMD3<Float>(1, 0.94, 0.8).nsColor
        sun.intensity = 0
        sunNode.light = sun
        scene.rootNode.addChildNode(sunNode)
    }

    /// A faint ring of light the model stands on.
    private func setUpStage() {
        func circle(_ radius: Float) -> [SIMD3<Float>] {
            (0...96).map { SIMD3(radius * sin(2 * .pi * Float($0) / 96), 0, radius * cos(2 * .pi * Float($0) / 96)) }
        }
        let ticks = (0..<72).map { index -> [SIMD3<Float>] in
            let angle = 2 * Float.pi * Float(index) / 72
            let way = SIMD3(sin(angle), 0, cos(angle))
            return [way * 1.03, way * (index % 6 == 0 ? 1.1 : 1.06)]
        }
        stageLine.shaderModifiers = SolidShading.line
        Self.prepareLine(stageLine)
        stageLine.diffuse.contents = SolidFinish.gold.nsColor
        set(stageLine, ["liftFrom": 0, "liftSize": 1, "built": 1, "seen": 1])
        let rings = SCNNode(geometry: Self.lines([circle(1), circle(0.94)] + ticks, stageLine))
        rings.castsShadow = false
        let glow = SCNPlane(width: 2.3, height: 2.3)
        stageGlow.lightingModel = .constant
        stageGlow.diffuse.contents = SolidShading.halo
        stageGlow.multiply.contents = SolidFinish.gold.nsColor
        stageGlow.writesToDepthBuffer = false
        stageGlow.isDoubleSided = true
        glow.materials = [stageGlow]
        let floor = SCNNode(geometry: glow)
        floor.simdOrientation = simd_quatf(angle: -.pi / 2, axis: SIMD3(1, 0, 0))
        floor.castsShadow = false
        floor.renderingOrder = -2
        rings.renderingOrder = -1
        stage.addChildNode(floor)
        stage.addChildNode(rings)
    }

    private func set(_ material: SCNMaterial, _ values: [String: Float]) {
        for (name, value) in values { material.setValue(NSNumber(value: value), forKey: name) }
    }

    private static func prepareLine(_ material: SCNMaterial) {
        material.lightingModel = .constant
        material.isDoubleSided = true
        material.blendMode = .alpha
        material.writesToDepthBuffer = false
    }

    // MARK: Following the model

    /// Takes over a model told further; its parts keep the bodies they have.
    private func follow(_ model: SolidModel) {
        let kept = self.model.script.shared(with: model.script)
        for (index, body) in bodies where index >= kept {
            (body.nodes + body.tips + body.halos).forEach { $0.removeFromParentNode() }
            bodies[index] = nil
        }
        self.model = model
        findPatches()
    }

    private func findPatches() {
        patches = [:]
        for (index, entry) in model.script.entries.enumerated() {
            if case let .patch(on, _) = entry.part.form, let ball = model.script.index[on] { patches[ball, default: []].append(index) }
        }
    }

    /// Its first picture takes many times longer than the rest, so it is drawn small, unseen and
    /// away from the main thread, before the model's sentence sounds.
    func warm(_ queue: MTLCommandQueue) {
        guard let canvas = SolidCanvas(queue, width: 64, height: 40), let picture = canvas.picture else { return }
        let whole = model.script.steps.map { _ in 1.0 }
        model.update(shares: whole, told: whole, passed: 0, clock: 0, still: true, ended: false)
        update(model, shares: whole, still: true)
        let warming = DispatchGroup()
        self.warming = warming
        let pass = canvas.pass(into: picture, reverse: renderer.usesReverseZ)
        nonisolated(unsafe) let (renderer, unsafePass) = (renderer, pass)
        DispatchQueue.global(qos: .userInitiated).async(group: warming) {
            guard let buffer = queue.makeCommandBuffer() else { return }
            renderer.render(
                atTime: 0, viewport: CGRect(x: 0, y: 0, width: 64, height: 40), commandBuffer: buffer, passDescriptor: unsafePass)
            buffer.commit()
            buffer.waitUntilCompleted()
        }
    }

    /// Whether it can be drawn without holding anything up.
    var isReady: Bool {
        if let warming, warming.wait(timeout: .now()) == .timedOut { return false }
        warming = nil
        return true
    }

    /// For pictures, which have time to wait.
    func waitUntilReady() {
        warming?.wait()
    }

    func update(_ model: SolidModel, shares: [Double], still: Bool) {
        if model !== self.model { follow(model) }
        SCNTransaction.begin()
        SCNTransaction.disableActions = true
        defer { SCNTransaction.commit() }
        eye.simdTransform = model.camera.matrix
        eye.camera?.zNear = Double(max(model.camera.distance * 0.02, 1e-4))
        eye.camera?.zFar = Double(model.camera.distance * 8)
        let thin = SolidCamera.slope / Float(model.frame.height)
        let begun = SolidScript.ease(Float(min(1, (shares.first ?? 0) * 3)))
        if let side = model.sun.side { sunNode.simdOrientation = simd_quatf(from: SIMD3(0, 0, -1), to: side.vector.z > 0.5 ? SIMD3(0, 0.001, -1) : -side.vector) }
        let sunny = CGFloat(model.sun.share)
        sun.intensity = 2300 * sunny
        for lamp in lamps { lamp.light.intensity = lamp.strength * (1 - sunny * 0.97) }
        scene.lightingEnvironment.intensity = Self.ambience * (1 - sunny * 0.88)
        stage.simdPosition = model.foot.middle - SIMD3(0, model.foot.radius * 0.03, 0)
        stage.simdScale = SIMD3(repeating: model.foot.radius * (0.86 + 0.14 * begun))
        // Seen from below, a stage would hide the model.
        let level = min(1, max(0, (model.camera.tilt - 1) / 8))
        stage.opacity = CGFloat(begun * level)
        stageLine.transparency = 0.42
        stageGlow.transparency = 0.17
        set(stageLine, ["thin": thin * 1.6])
        for index in model.script.entries.indices where model.script.entries[index].part.isDrawn {
            update(index, shares, thin: thin, still: still)
        }
    }

    private func update(_ index: Int, _ shares: [Double], thin: Float, still: Bool) {
        let built = still ? (model.script.built(index, shares) > 0.35 ? 1 : 0) : model.script.built(index, shares)
        let entry = model.script.entries[index]
        let seen = model.pose.presence(index)
        guard built > 0, seen > 0.005 else {
            if let body = bodies[index] { (body.nodes + body.tips + body.halos).forEach { $0.isHidden = true } }
            return
        }
        let body = bodies[index] ?? make(index)
        bodies[index] = body
        let cut = (model.cut(index, shares)).rounded()
        if cut != body.cut { shape(body, index, cut) }
        let copies = model.pose.copies[index]
        while body.nodes.count < copies.count { addCopy(body) }
        let finish = model.finish(index, shares)
        if finish != body.finish { dress(body, finish, entry.part) }
        paint(body, index, shares)
        let emphasis = model.emphasis(index, shares)
        // Under sunlight the far side stays dark.
        let dark = 1 - model.sun.share * 0.8
        let shade = emphasis < 0 ? 1 + emphasis * 0.66 : 1
        for material in body.materials { set(material, ["built": built, "seen": seen]) }
        for material in [body.surface, body.section] { set(material, ["shade": shade, "lit": max(0, emphasis) * 0.5 * dark + (model.isHovered(index) ? 0.75 : 0), "rim": finish.rim * dark]) }
        body.line.transparency = CGFloat(min(1, finish.edgeAlpha * (emphasis < 0 ? 1 + emphasis * 0.6 : 1 + emphasis * 0.5)))
        set(body.line, ["thin": thin * (2.1 + max(0, emphasis) * 1.4)])
        let thick = entry.part.ends?.thick
        for (copy, node) in body.nodes.enumerated() {
            node.isHidden = copy >= copies.count
            guard copy < copies.count else { continue }
            if let thick {
                join(body, copy, copies[copy], thick, isArrow: entry.part.isArrow, built)
            } else {
                var place = copies[copy]
                // It settles into its place as it is built.
                let rise = (1 - SolidScript.ease(built)) * model.foot.radius * 0.07
                place.columns.3.y += rise
                node.simdTransform = place
            }
            if copy < body.halos.count {
                let halo = body.halos[copy]
                let size = (model.meshes[index].high - model.meshes[index].low).max() * (entry.part.ends == nil ? 1 : 0)
                let scale = length(copies[copy].columns.0)
                halo.simdPosition = copies[copy].moving(model.centers[index])
                halo.simdScale = SIMD3(repeating: size * scale * 2.1)
                halo.opacity = CGFloat(built * shade * seen * 0.42)
                halo.isHidden = size == 0
            }
        }
    }

    /// A rod or arrow between its ends, growing from the first to the second.
    private func join(_ body: Body, _ copy: Int, _ place: simd_float4x4, _ thick: Float, isArrow: Bool, _ built: Float) {
        let size = length(place.columns.1)
        let head = isArrow ? min(thick * 3.4, size * 0.5) : 0
        let grown = max(1e-3, (size - head) * SolidScript.ease(built))
        var shaft = place
        shaft.columns.0 *= thick
        shaft.columns.2 *= thick
        shaft.columns.1 *= grown / size
        body.nodes[copy].simdTransform = shaft
        guard isArrow else { return }
        while body.tips.count <= copy {
            let tip = SCNNode(geometry: Self.geometry(SolidModel.tip, [body.surface, body.section]))
            scene.rootNode.addChildNode(tip)
            body.tips.append(tip)
        }
        var tip = place
        tip.columns.0 *= thick * 2.7
        tip.columns.2 *= thick * 2.7
        tip.columns.1 *= head / size
        tip.columns.3 += place.columns.1 * (grown / size)
        body.tips[copy].simdTransform = tip
        body.tips[copy].isHidden = built < 0.05
    }

    // MARK: Bodies

    private func make(_ index: Int) -> Body {
        let body = Body(index)
        for material in [body.surface, body.section] {
            material.lightingModel = .physicallyBased
            material.shaderModifiers = SolidShading.body
            material.isDoubleSided = true
        }
        body.line.shaderModifiers = SolidShading.line
        Self.prepareLine(body.line)
        return body
    }

    private func shape(_ body: Body, _ index: Int, _ cut: Float) {
        let isRod = model.script.entries[index].part.ends != nil
        let mesh = isRod ? model.meshes[index] : model.cutMesh(index, cut)
        let geometry = Self.geometry(mesh, [body.surface, body.section])
        // Lines around thin rods only blur them.
        let edges = mesh.edges.isEmpty || isRod ? nil : Self.lines(mesh.edges, body.line)
        body.cut = cut
        if let finish = body.finish { body.surface.isDoubleSided = finish.alpha > 0.99 || cut > 0.5 }
        // Built up all the way round whatever the cut leaves.
        let whole = model.meshes[index]
        body.lift = isRod ? (-1, 0.5) : (whole.low.y, max(whole.high.y - whole.low.y, 1e-4))
        for material in body.materials { set(material, ["liftFrom": body.lift.from, "liftSize": body.lift.size]) }
        if body.nodes.isEmpty {
            let node = SCNNode(geometry: geometry)
            let line = SCNNode(geometry: edges)
            line.castsShadow = false
            line.renderingOrder = 20
            node.addChildNode(line)
            scene.rootNode.addChildNode(node)
            body.nodes = [node]
            body.lines = [line]
        } else {
            body.nodes.forEach { $0.geometry = geometry }
            body.lines.forEach { $0.geometry = edges }
        }
        order(body)
    }

    private func isCompact(_ mesh: SolidMesh) -> Bool {
        let size = mesh.high - mesh.low
        return size.min() > size.max() * 0.3
    }

    private func addCopy(_ body: Body) {
        let node = SCNNode(geometry: body.nodes[0].geometry)
        let line = SCNNode(geometry: body.lines[0].geometry)
        line.castsShadow = false
        line.renderingOrder = 20
        node.addChildNode(line)
        scene.rootNode.addChildNode(node)
        body.nodes.append(node)
        body.lines.append(line)
        order(body)
    }

    private func order(_ body: Body) {
        let clear = (body.finish?.alpha ?? 1) < 0.99, glows = body.finish?.glows ?? false
        for node in body.nodes + body.tips {
            node.renderingOrder = clear ? 10 : 0
            node.castsShadow = !clear && !glows
        }
    }

    private func dress(_ body: Body, _ finish: SolidFinish, _ part: SolidPart) {
        body.finish = finish
        let clear = finish.alpha < 0.99
        if body.painted.isEmpty { body.surface.diffuse.contents = finish.body.nsColor }
        // A cut face shows what the part is made of, a little brighter.
        body.section.diffuse.contents = (finish.body * 0.8 + 0.05).nsColor
        for material in [body.surface, body.section] {
            material.metalness.contents = finish.metal
            material.roughness.contents = finish.rough
            material.emission.contents = finish.light.nsColor
            material.transparent.contents = NSColor(white: 1, alpha: CGFloat(finish.alpha))
            material.transparencyMode = .aOne
            material.blendMode = .alpha
            material.writesToDepthBuffer = !clear
            // The far side of whole glass shows only as streaks through the near one.
            material.isDoubleSided = !clear || body.cut > 0.5
            material.setValue(NSValue(scnVector3: finish.rimColor.vector), forKey: "rimColor")
            set(material, ["soft": finish.glows ? 1 : 0])
        }
        body.section.metalness.contents = finish.metal * 0.5
        body.section.roughness.contents = 0.6
        body.line.diffuse.contents = finish.edge.nsColor
        order(body)
        // Only something compact has one glow around it.
        guard finish.glows, part.ends == nil, isCompact(model.meshes[body.index]) else {
            body.halos.forEach { $0.removeFromParentNode() }
            body.halos = []
            return
        }
        while body.halos.count < min(body.nodes.count, 24) {
            let plane = SCNPlane(width: 1, height: 1)
            let material = SCNMaterial()
            material.lightingModel = .constant
            material.diffuse.contents = SolidShading.halo
            material.blendMode = .add
            material.writesToDepthBuffer = false
            plane.materials = [material]
            let halo = SCNNode(geometry: plane)
            halo.constraints = [SCNBillboardConstraint()]
            halo.castsShadow = false
            halo.renderingOrder = 30
            scene.rootNode.addChildNode(halo)
            body.halos.append(halo)
        }
        for halo in body.halos { halo.geometry?.firstMaterial?.multiply.contents = (finish.light * 0.75).nsColor }
    }

    /// The areas painted on a ball, each fading in with its own turn.
    private func paint(_ body: Body, _ index: Int, _ shares: [Double]) {
        guard let own = patches[index] else { return }
        let levels = own.map { patch -> CGFloat in
            let entry = model.script.entries[patch]
            let share = entry.step == model.script.entries[index].step
                ? model.script.built(index, shares) : Float(shares[entry.step])
            // In a few levels: each repaints the whole ball.
            return CGFloat((share * 5).rounded(.down) / 5)
        }
        guard levels != body.painted else { return }
        body.painted = levels
        let base = model.finish(index, shares).body
        body.surface.diffuse.contents = SolidShading.painted(base, zip(own, levels).compactMap { patch, level in
            guard case let .patch(_, outline) = model.script.entries[patch].part.form else { return nil }
            let tint = model.script.looks(patch, shares).last?.look.tint
            return (outline, (tint ?? .gold).color, level)
        })
        body.surface.diffuse.wrapS = .repeat
        body.surface.diffuse.mipFilter = .linear
        body.surface.diffuse.maxAnisotropy = 8
    }

    private static func geometry(_ mesh: SolidMesh, _ materials: [SCNMaterial]) -> SCNGeometry {
        let sources = [
            SCNGeometrySource(vertices: mesh.positions.map(\.vector)), SCNGeometrySource(normals: mesh.normals.map(\.vector)),
            SCNGeometrySource(textureCoordinates: mesh.uvs.map { CGPoint(x: CGFloat($0.x), y: CGFloat($0.y)) }),
        ]
        let lists = mesh.sections.isEmpty ? [mesh.triangles] : [mesh.triangles, mesh.sections]
        let geometry = SCNGeometry(sources: sources, elements: lists.map { SCNGeometryElement(indices: $0, primitiveType: .triangles) })
        geometry.materials = Array(materials.prefix(lists.count))
        return geometry
    }

    private static func lines(_ edges: [[SIMD3<Float>]], _ material: SCNMaterial) -> SCNGeometry {
        var points: [SCNVector3] = [], ways: [SCNVector3] = [], sides: [CGPoint] = [], list: [UInt32] = []
        for line in edges where line.count > 1 {
            // A sharp corner starts a new stretch, so its width never folds.
            for (a, b) in zip(line, line.dropFirst()) where a != b {
                let way = normalize(b - a).vector, base = UInt32(points.count)
                for (point, side) in [(a, 1.0), (a, -1.0), (b, 1.0), (b, -1.0)] {
                    points.append(point.vector)
                    ways.append(way)
                    sides.append(CGPoint(x: side, y: 0))
                }
                list += [base, base + 1, base + 2, base + 1, base + 3, base + 2]
            }
        }
        let geometry = SCNGeometry(
            sources: [SCNGeometrySource(vertices: points), SCNGeometrySource(normals: ways), SCNGeometrySource(textureCoordinates: sides)],
            elements: [SCNGeometryElement(indices: list, primitiveType: .triangles)])
        geometry.materials = [material]
        return geometry
    }

    // MARK: Rendering

    /// Draws the model into `texture`, smoothed, and waits for nothing.
    func render(into texture: MTLTexture, through canvas: SolidCanvas, with buffer: MTLCommandBuffer) {
        renderer.render(
            atTime: 0, viewport: CGRect(x: 0, y: 0, width: canvas.size.width, height: canvas.size.height),
            commandBuffer: buffer, passDescriptor: canvas.pass(into: texture, reverse: renderer.usesReverseZ))
    }
}

extension SolidPart {
    var isArrow: Bool { if case .arrow = form { true } else { false } }
}
