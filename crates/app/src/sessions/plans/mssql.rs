//! Streaming Showplan XML reader. Preserve raw XML separately. No entity
//! definitions or network/file references are resolved from pasted plans.
use super::Node;
use quick_xml::{Reader, XmlVersion, events::Event};

// These counters exist only in an imported plan captured during execution.
// Never treat a missing worker counter as zero or add parallel elapsed times.
struct Runtime {
    rows: Option<u64>,
    executions: Option<u64>,
    elapsed_ms: Option<u64>,
    logical_reads: Option<u64>,
}
impl Runtime {
    fn merge(self, other: Self) -> Self {
        let sum = |a: Option<u64>, b: Option<u64>| a?.checked_add(b?);
        Self {
            rows: sum(self.rows, other.rows),
            executions: sum(self.executions, other.executions),
            elapsed_ms: self.elapsed_ms.zip(other.elapsed_ms).map(|(a, b)| a.max(b)),
            logical_reads: sum(self.logical_reads, other.logical_reads),
        }
    }
    fn show(self, node: &mut Node) {
        let number = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_default();
        node.actual = number(self.rows);
        node.loops = number(self.executions);
        if let Some(ms) = self.elapsed_ms {
            node.time = format!("{ms} ms (máx.)");
        }
        if let Some(reads) = self.logical_reads {
            node.reads = format!("{reads} lógicas");
        }
    }
}

pub(super) fn parse(text: &str) -> Result<(Vec<Node>, String), String> {
    let mut xml = Reader::from_str(text);
    let mut nodes = Vec::<Node>::new();
    let mut stack = Vec::<(usize, Option<Runtime>)>::new();
    let mut settings = String::new();
    let mut root = false;
    let mut closed = false;
    let mut predicate = 0usize;
    let invalid = || "Showplan XML incompleto ou inválido.".to_owned();
    loop {
        let event = xml
            .read_event()
            .map_err(|e| format!("Showplan XML inválido. {e}"))?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let attr = |key: &[u8]| -> Result<String, String> {
                    let Some(a) = tag.try_get_attribute(key).map_err(|_| invalid())? else {
                        return Ok(String::new());
                    };
                    Ok(
                        a.decoded_and_normalized_value(XmlVersion::Implicit1_0, xml.decoder())
                            .map_err(|_| invalid())?
                            .into_owned(),
                    )
                };
                let name = tag.local_name();
                if closed || (!root && name.as_ref() != b"ShowPlanXML") {
                    return Err(invalid());
                }
                match name.as_ref() {
                    b"ShowPlanXML" => {
                        if root || empty {
                            return Err(invalid());
                        }
                        root = true;
                        let build = attr(b"Build")?;
                        if !build.is_empty() {
                            settings = format!("Build {build}");
                        }
                    }
                    b"RelOp" => {
                        if stack.len() > 256 || nodes.len() >= 50_000 {
                            return Err("Plano muito grande para a árvore.".into());
                        }
                        let mut operation = attr(b"PhysicalOp")?;
                        let logical = attr(b"LogicalOp")?;
                        if !logical.is_empty() && logical != operation {
                            if !operation.is_empty() {
                                operation.push_str(" · ");
                            }
                            operation.push_str(&logical);
                        }
                        let n = nodes.len();
                        nodes.push(Node {
                            depth: stack.len(),
                            operation,
                            cost: attr(b"EstimatedTotalSubtreeCost")?,
                            rows: attr(b"EstimateRows")?,
                            ..Default::default()
                        });
                        if !empty {
                            stack.push((n, None));
                        }
                    }
                    b"RunTimeCountersPerThread" if !stack.is_empty() => {
                        let (_, total) = stack.last_mut().unwrap();
                        let part = Runtime {
                            rows: attr(b"ActualRows")?.parse().ok(),
                            executions: attr(b"ActualExecutions")?.parse().ok(),
                            elapsed_ms: attr(b"ActualElapsedms")?.parse().ok(),
                            logical_reads: attr(b"ActualLogicalReads")?.parse().ok(),
                        };
                        *total = Some(match total.take() {
                            Some(previous) => previous.merge(part),
                            None => part,
                        });
                    }
                    b"SpillToTempDb" if !stack.is_empty() => {
                        nodes[stack.last().unwrap().0].temp = "Spill em tempdb".into();
                    }
                    b"Object" if !stack.is_empty() => {
                        let current = &mut nodes[stack.last().unwrap().0];
                        let table = [attr(b"Schema")?, attr(b"Table")?, attr(b"Index")?]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(".");
                        if !table.is_empty() && current.object.is_empty() {
                            current.object = table;
                        }
                    }
                    b"Predicate" | b"SeekPredicates" | b"Residual" | b"ProbeResidual" if !empty => {
                        predicate += 1
                    }
                    b"ScalarOperator" if predicate > 0 && !stack.is_empty() => {
                        let current = &mut nodes[stack.last().unwrap().0];
                        if current.predicate.is_empty() {
                            current.predicate = attr(b"ScalarString")?;
                        }
                    }
                    _ => {}
                }
            }
            Event::End(tag) => match tag.local_name().as_ref() {
                b"RelOp" => {
                    let (operator, runtime) = stack.pop().ok_or_else(invalid)?;
                    if let Some(runtime) = runtime {
                        runtime.show(&mut nodes[operator]);
                    }
                }
                b"ShowPlanXML" => closed = true,
                b"Predicate" | b"SeekPredicates" | b"Residual" | b"ProbeResidual" => {
                    predicate = predicate.saturating_sub(1)
                }
                _ => {}
            },
            Event::DocType(_) => return Err("O Showplan XML não aceita declarações DTD.".into()),
            Event::Eof => break,
            _ => {}
        }
    }
    if !root || !closed || !stack.is_empty() {
        return Err(invalid());
    }
    Ok((nodes, settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mssql_import_actual_plan_does_not_add_parallel_times_or_mix_operators() {
        let xml = r#"<ShowPlanXML><RelOp PhysicalOp="Sort" EstimateRows="10">
          <Warnings><SpillToTempDb SpillLevel="1"/></Warnings>
          <RunTimeInformation>
            <RunTimeCountersPerThread Thread="1" ActualRows="5" ActualExecutions="1" ActualElapsedms="17" ActualLogicalReads="18"/>
            <RunTimeCountersPerThread Thread="2" ActualRows="6" ActualExecutions="1" ActualElapsedms="12"/>
          </RunTimeInformation>
          <RelOp PhysicalOp="Index Scan"><RunTimeInformation>
            <RunTimeCountersPerThread Thread="0" ActualRows="0" ActualLogicalReads="25"/>
          </RunTimeInformation></RelOp>
        </RelOp></ShowPlanXML>"#;
        let (nodes, _) = parse(xml).unwrap();
        assert_eq!(nodes[0].actual, "11");
        assert_eq!(nodes[0].loops, "2");
        assert_eq!(nodes[0].time, "17 ms (máx.)");
        assert!(nodes[0].reads.is_empty());
        assert!(nodes[0].temp.contains("tempdb"));
        assert_eq!(nodes[1].actual, "0");
        assert_eq!(nodes[1].reads, "25 lógicas");
        assert!(nodes[1].time.is_empty() && nodes[1].loops.is_empty());
    }
    #[test]
    fn mssql_import_estimates_handles_escaping_and_never_infers_execution() {
        let xml = r#"<ShowPlanXML xmlns="http://schemas.microsoft.com/sqlserver/2004/07/showplan" Build="16.0">
        <RelOp PhysicalOp="Filter" LogicalOp="Filter" EstimateRows="15" EstimatedTotalSubtreeCost="0.23">
          <Filter><RelOp PhysicalOp="Index Seek"><IndexScan><Object Schema="[dbo]" Table="[A&amp;B]" Index="[IX]"/></IndexScan></RelOp>
          <Predicate><ScalarOperator ScalarString="[id]&gt;(7)"/></Predicate></Filter>
        </RelOp></ShowPlanXML>"#;
        let (nodes, version) = parse(xml).unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].predicate, "[id]>(7)");
        assert_eq!(nodes[0].rows, "15");
        assert!(nodes[0].actual.is_empty() && nodes[0].time.is_empty());
        assert_eq!(nodes[1].depth, 1);
        assert_eq!(nodes[1].object, "[dbo].[A&B].[IX]");
        assert!(version.contains("16.0"));
        assert!(parse("<ShowPlanXML><RelOp>").is_err());
        assert!(parse("<!DOCTYPE ShowPlanXML><ShowPlanXML/>").is_err());
    }
}
