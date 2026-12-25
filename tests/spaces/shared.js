// One for all pages that share their storage.
let known = "";
onconnect = ({ ports: [port] }) => (port.onmessage = ({ data }) => (port.postMessage(known), (known = data)));
