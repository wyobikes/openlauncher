import ReactDOM from "react-dom/client";
import App from "./App";

// No StrictMode: its double-mount in dev would create and position the native browser webview twice.
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(<App />);
