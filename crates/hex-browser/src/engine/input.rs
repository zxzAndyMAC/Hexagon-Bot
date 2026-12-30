use super::*;

impl BrowserSession {
    pub(super) fn hit_at(
        &mut self,
        obs: &Observation,
        x: i64,
        y: i64,
    ) -> Result<(u64, Option<u64>, i64, i64)> {
        // Blink converts document coordinates to frame coordinates internally.
        // Input events and DOM box quads instead use viewport CSS pixels.
        let page_x = obs.x.checked_add(x).ok_or(Error::Protocol)?;
        let page_y = obs.y.checked_add(y).ok_or(Error::Protocol)?;
        let hit = self.link.call(
            "DOM.getNodeForLocation",
            json!({"x":page_x,"y":page_y}),
            Some(obs.epoch),
        )?;
        if hit["frameId"] != obs.document.frame {
            return Err(Error::StaleFrame);
        }
        let backend = hit["backendNodeId"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(Error::Protocol)?;
        Ok((backend, hit["nodeId"].as_u64(), page_x, page_y))
    }

    /// Host overlay hit test. Never dispatches input, changes focus, or injects
    /// markup. Reject cross-frame hits instead of mixing coordinate spaces.
    pub fn annotate(&mut self, id: FrameId, point: ImagePoint, note: &str) -> Result<Annotation> {
        let (x, y) = point.css(self.viewport)?;
        let note = self.link.shared.filter.text(note).ok_or(Error::Denied)?;
        let obs = self.validate(id)?;
        let epoch = Some(obs.epoch);
        let (backend, _, page_x, page_y) = self.hit_at(&obs, x, y)?;
        let node = json!({"backendNodeId":backend});
        let model = self.link.call("DOM.getBoxModel", node.clone(), epoch)?;
        let bbox = bounds(&model["model"]["border"], Some((x, y)))?;
        let desc = self.link.call("DOM.describeNode", node, epoch)?;
        let ax = self.link.call(
            "Accessibility.getPartialAXTree",
            json!({"backendNodeId":backend,"fetchRelatives":false}),
            epoch,
        )?;
        self.validate(id)?;
        let filter = &self.link.shared.filter;
        let el = &desc["node"];
        if el["backendNodeId"] != backend || el["nodeType"] != 1 {
            return Err(Error::StaleFrame);
        }
        let tag = filter
            .text(field(&el["localName"])?)
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .ok_or(Error::Denied)?;
        let mut attributes = Vec::new();
        for pair in if el.get("attributes").is_some() {
            attrs(el)?
        } else {
            Vec::new()
        } {
            if matches!(pair.0, "type" | "role" | "lang" | "dir")
                && filter.safe(pair.0)
                && let Some(value) = filter.text(pair.1)
            {
                attributes.push((pair.0.to_owned(), value));
            }
        }
        let ax_node = ax["nodes"].as_array().and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["backendDOMNodeId"] == backend && node["ignored"] == false)
        });
        let summary = |key: &str| {
            ax_node
                .and_then(|n| n[key]["value"].as_str())
                .and_then(|s| filter.text(s))
        };
        let role = summary("role");
        let name = summary("name");
        let snippet = format!("{} {}", tag, name.as_deref().unwrap_or_default());
        let core = ElementAnnotation::new(ElementAnnotationInput {
            url: filter.origin(&obs.document.origin),
            css_selector: tag.clone(),
            fallback_locator: None,
            dom_snippet: filter.text(&snippet).unwrap_or_default(),
            bbox,
            viewport_dpr_milli: self.viewport.dpr_milli,
            cropped_png_ref: String::new(),
            user_note: note,
        });
        Ok(Annotation {
            core,
            frame: id,
            tag,
            attributes,
            role,
            name,
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Protocol)?
                .as_millis() as u64,
            page_x,
            page_y,
        })
    }

    pub fn drag(&mut self, id: FrameId, points: &[ImagePoint]) -> Result<()> {
        if !(2..=64).contains(&points.len()) {
            return Err(Error::InvalidInput);
        }
        let vertices = points
            .iter()
            .map(|p| p.css(self.viewport))
            .collect::<Result<Vec<_>>>()?;
        let (x, y) = vertices[0];
        let mut path = vec![(x, y)];
        // Reserve a move for each vertex, then divide spare moves by segment length.
        let lengths: Vec<_> = vertices
            .windows(2)
            .map(|pair| {
                let [(a, b), (c, d)] = [pair[0], pair[1]];
                ((c - a) as f64).hypot((d - b) as f64)
            })
            .collect();
        let total = lengths.iter().sum::<f64>();
        if total == 0.0 {
            return Err(Error::InvalidInput);
        }
        let spare = 125 - lengths.len();
        for (pair, length) in vertices.windows(2).zip(lengths) {
            let (a, b) = pair[0];
            let (c, d) = pair[1];
            let cap = 1 + (spare as f64 * length / total).floor() as i64;
            let steps = ((length / 10.0).round() as i64).clamp(1, cap);
            for i in 1..=steps {
                path.push((a + (c - a) * i / steps, b + (d - b) * i / steps));
            }
        }
        let obs = self.validate(id)?;
        for &(px, py) in &path {
            self.hit_at(&obs, px, py)?;
        }
        self.validate(id)?;
        let epoch = Some(obs.epoch);
        let method = "Input.dispatchMouseEvent";
        self.write(
            method,
            json!({"type":"mouseMoved","x":x,"y":y,"buttons":0}),
            epoch,
        )?;
        let send = |this: &mut Self| -> Result<()> {
            this.write(method,json!({"type":"mousePressed","x":x,"y":y,"button":"left","buttons":1,"clickCount":1}),epoch)?;
            for &(x, y) in &path[1..] {
                this.write(
                    method,
                    json!({"type":"mouseMoved","x":x,"y":y,"button":"left","buttons":1}),
                    epoch,
                )?;
            }
            let (x, y) = path[path.len() - 1];
            this.write(method,json!({"type":"mouseReleased","x":x,"y":y,"button":"left","buttons":0,"clickCount":1}),epoch)?;
            Ok(())
        };
        send(self).or_else(|_| self.unknown())
    }

    pub fn click(&mut self, id: FrameId, point: ImagePoint) -> Result<()> {
        let (x, y) = point.css(self.viewport)?;
        let obs = self.validate(id)?;
        let (backend, ..) = self.hit_at(&obs, x, y)?;
        let target = json!({"backendNodeId":backend});
        let desc = self
            .link
            .call("DOM.describeNode", target.clone(), Some(obs.epoch))?;
        if desc["node"]["backendNodeId"] != backend {
            return Err(Error::StaleFrame);
        }
        self.validate(id)?;
        if desc["node"]["localName"] == "select" {
            // A native popup is outside the headless surface. Keep keys on the select.
            // A background headless target otherwise reports no :focus after DOM.focus.
            self.write("Page.bringToFront", json!({}), Some(obs.epoch))?;
            if self.write("DOM.focus", target, Some(obs.epoch)).is_err() {
                return self.unknown();
            }
            return Ok(());
        }
        let event = |kind: &str| json!({"type":kind,"x":x,"y":y,"button":"left","clickCount":1});
        self.write(
            "Input.dispatchMouseEvent",
            event("mousePressed"),
            Some(id.document_epoch),
        )?;
        if self
            .write(
                "Input.dispatchMouseEvent",
                event("mouseReleased"),
                Some(id.document_epoch),
            )
            .is_err()
        {
            return self.unknown();
        }
        Ok(())
    }

    pub fn scroll(&mut self, id: FrameId, point: ImagePoint, dx: i32, dy: i32) -> Result<()> {
        let (x, y) = point.css(self.viewport)?;
        if dx.unsigned_abs() > 4096 || dy.unsigned_abs() > 4096 || (dx == 0 && dy == 0) {
            return Err(Error::InvalidInput);
        }
        self.validate(id)?;
        self.write(
            "Input.dispatchMouseEvent",
            json!({"type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy}),
            Some(id.document_epoch),
        )?;
        Ok(())
    }

    /// Only plain, focused, non-sensitive text controls in the main document.
    pub fn insert_text(&mut self, id: FrameId, input: TextInput) -> Result<()> {
        if input.0.is_empty()
            || !self.link.shared.filter.safe(&input.0)
            || (input.0.bytes().filter(u8::is_ascii_digit).count() >= 4
                && input
                    .0
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c.is_whitespace()))
        {
            return Err(Error::Denied);
        }
        self.check_focus(id, false)?;
        self.write(
            "Input.insertText",
            json!({"text":input.0}),
            Some(id.document_epoch),
        )?;
        Ok(())
    }

    pub fn key_press(&mut self, id: FrameId, key: crate::NavKey) -> Result<()> {
        use crate::NavKey::*;
        let (key, code, vk) = match key {
            ArrowDown => ("ArrowDown", "ArrowDown", 40),
            ArrowUp => ("ArrowUp", "ArrowUp", 38),
            ArrowLeft => ("ArrowLeft", "ArrowLeft", 37),
            ArrowRight => ("ArrowRight", "ArrowRight", 39),
            Enter => ("Enter", "Enter", 13),
            Escape => ("Escape", "Escape", 27),
            Tab => ("Tab", "Tab", 9),
            Space => (" ", "Space", 32),
            Backspace => ("Backspace", "Backspace", 8),
        };
        self.check_focus(id, true)?;
        let event = |kind: &str| {
            json!({
                "type":kind,"key":key,"code":code,"windowsVirtualKeyCode":vk,
            })
        };
        let epoch = Some(id.document_epoch);
        self.write("Input.dispatchKeyEvent", event("rawKeyDown"), epoch)?;
        if self
            .write("Input.dispatchKeyEvent", event("keyUp"), epoch)
            .is_err()
        {
            return self.unknown();
        }
        Ok(())
    }

    fn check_focus(&mut self, id: FrameId, navigation: bool) -> Result<()> {
        self.validate(id)?;
        let epoch = Some(id.document_epoch);
        let doc = self
            .link
            .call("DOM.getDocument", json!({"depth":0}), epoch)?;
        let root = doc["root"]["nodeId"].as_u64().ok_or(Error::Protocol)?;
        let focused = self.link.call(
            "DOM.querySelector",
            json!({"nodeId":root,"selector":":focus"}),
            epoch,
        )?;
        let node = focused["nodeId"]
            .as_u64()
            .filter(|n| *n != 0)
            .ok_or(Error::Denied)?;
        let desc = self
            .link
            .call("DOM.describeNode", json!({"nodeId":node}), epoch)?;
        check_control(&self.link.shared.filter, &desc["node"], navigation)?;
        self.validate(id)?;
        let now = self.link.call(
            "DOM.querySelector",
            json!({"nodeId":root,"selector":":focus"}),
            epoch,
        )?;
        if now["nodeId"] != node {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

fn check_control(f: &Filter, node: &Value, navigation: bool) -> Result<()> {
    if !(matches!(node["localName"].as_str(), Some("input" | "textarea"))
        || (navigation && node["localName"] == "select"))
    {
        return Err(Error::Denied);
    }
    for (key, value) in attrs(node)? {
        if !f.safe(key)
            || !f.safe(value)
            || [
                "pin",
                "cvv",
                "cvc",
                "card",
                "auth",
                "pass",
                "otp",
                "pwd",
                "ssn",
                "验证码",
                "密码",
            ]
            .iter()
            .any(|s| value.to_lowercase().contains(s))
            || matches!(key, "readonly" | "disabled" | "hidden" | "inputmode")
            || (key == "type" && !matches!(value, "text" | "search"))
            || (key == "autocomplete" && value != "off")
        {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

pub(super) fn attrs(node: &Value) -> Result<Vec<(&str, &str)>> {
    let values = node["attributes"].as_array().ok_or(Error::Protocol)?;
    if !values.len().is_multiple_of(2) || values.len() > 512 {
        return Err(Error::Denied);
    }
    values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok((field(&pair[0])?, pair[1].as_str().ok_or(Error::Protocol)?)))
        .collect()
}

impl ImagePoint {
    pub(super) fn css(self, viewport: Viewport) -> Result<(i64, i64)> {
        fn axis(value: f64, extent: f64, size: u32) -> Result<i64> {
            if !extent.is_finite() || !(0.0..extent).contains(&value) {
                return Err(Error::InvalidInput);
            }
            let css = (value / extent * f64::from(size)).floor() as i64;
            if css >= i64::from(size) {
                return Err(Error::InvalidInput);
            }
            Ok(css)
        }
        Ok((
            axis(self.x, self.width, viewport.width)?,
            axis(self.y, self.height, viewport.height)?,
        ))
    }
}

pub(super) fn bounds(quad: &Value, hit: Option<(i64, i64)>) -> Result<CssBoundingBox> {
    let coords = quad
        .as_array()
        .filter(|a| a.len() == 8)
        .ok_or(Error::Protocol)?;
    let axis = |i: usize, point: Option<i64>| -> Result<(i64, u64)> {
        let mut min = i64::MAX;
        let mut max = i64::MIN;
        for v in coords.iter().skip(i).step_by(2) {
            let n = v
                .as_f64()
                .filter(|n| n.abs() <= 1e9)
                .ok_or(Error::Protocol)?;
            let px = (n * 1000.0).round() as i64;
            min = min.min(px);
            max = max.max(px);
        }
        if min >= max || point.is_some_and(|p| !(min..max).contains(&(p * 1000))) {
            return Err(Error::StaleFrame);
        }
        Ok((min, (max - min) as u64))
    };
    let (x_milli_px, width_milli_px) = axis(0, hit.map(|p| p.0))?;
    let (y_milli_px, height_milli_px) = axis(1, hit.map(|p| p.1))?;
    Ok(CssBoundingBox {
        x_milli_px,
        y_milli_px,
        width_milli_px,
        height_milli_px,
    })
}
