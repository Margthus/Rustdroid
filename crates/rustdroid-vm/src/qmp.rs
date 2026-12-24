use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};
use tracing::debug;

use crate::{Result, VmError};

/// Minimal QEMU Machine Protocol (QMP) client over localhost TCP.
pub struct QmpClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl QmpClient {
    /// Connects to QMP on `127.0.0.1:<port>` and performs the `qmp_capabilities` handshake.
    pub fn connect(port: u16, timeout: Duration) -> Result<Self> {
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let writer = stream.try_clone()?;
        let mut client = Self {
            reader: BufReader::new(stream),
            writer,
        };

        // Read QMP greeting banner: {"QMP": {...}}
        let greeting = client.read_json_line()?;
        debug!(greeting = %greeting, "connected to QEMU QMP");

        // Negotiate capabilities before issuing commands.
        client.execute("qmp_capabilities", None)?;
        Ok(client)
    }

    /// Sends a QMP command and waits for its `return` or `error` response (skipping async events).
    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> Result<Value> {
        let payload = match arguments {
            Some(args) => json!({ "execute": command, "arguments": args }),
            None => json!({ "execute": command }),
        };

        let mut line = serde_json::to_string(&payload)
            .map_err(|e| VmError::QmpProtocol(e.to_string()))?;
        line.push_str("\r\n");
        self.writer.write_all(line.as_bytes())?;
        self.writer.flush()?;

        // Skip asynchronous QMP events until we receive the command response.
        for _ in 0..32 {
            let msg = self.read_json_line()?;
            if msg.get("event").is_some() {
                debug!(event = %msg, "ignoring async QMP event");
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(VmError::QmpProtocol(err.to_string()));
            }
            if let Some(ret) = msg.get("return") {
                return Ok(ret.clone());
            }
        }

        Err(VmError::QmpProtocol(format!(
            "no reply received for QMP command `{command}`"
        )))
    }

    /// Queries the current VM run status (e.g. `"running"`).
    pub fn query_status(&mut self) -> Result<String> {
        let ret = self.execute("query-status", None)?;
        Ok(ret
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    /// Sends an ACPI powerdown event so Android flushes `userdata.qcow2` cleanly.
    pub fn system_powerdown(&mut self) -> Result<()> {
        self.execute("system_powerdown", None)?;
        Ok(())
    }

    /// Immediately terminates the QEMU process cleanly from inside QMP.
    pub fn quit(&mut self) -> Result<()> {
        self.execute("quit", None)?;
        Ok(())
    }

    fn read_json_line(&mut self) -> Result<Value> {
        let mut buf = String::new();
        let n = self.reader.read_line(&mut buf)?;
        if n == 0 {
            return Err(VmError::QmpProtocol("unexpected EOF from QMP socket".into()));
        }
        serde_json::from_str(&buf).map_err(|e| VmError::QmpProtocol(e.to_string()))
    }
}

/// Returns `true` if a QEMU instance is currently listening on `qmp_port`.
pub fn is_qmp_reachable(qmp_port: u16) -> bool {
    QmpClient::connect(qmp_port, Duration::from_millis(300)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn qmp_handshake_and_query_status_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":9}},\"capabilities\":[]}}\r\n")
                .unwrap();

            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();

            // Expect qmp_capabilities
            reader.read_line(&mut line).unwrap();
            assert!(line.contains("qmp_capabilities"));
            sock.write_all(b"{\"return\":{}}\r\n").unwrap();

            // Send an async event before replying to query-status
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert!(line.contains("query-status"));
            sock.write_all(b"{\"event\":\"RESUME\"}\r\n").unwrap();
            sock.write_all(b"{\"return\":{\"running\":true,\"status\":\"running\"}}\r\n")
                .unwrap();
        });

        let mut client = QmpClient::connect(port, Duration::from_secs(2)).unwrap();
        let status = client.query_status().unwrap();
        assert_eq!(status, "running");

        server.join().unwrap();
    }
}
