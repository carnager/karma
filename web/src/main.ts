import { mount } from "svelte";
import App from "./App.svelte";
import "./app.css";
import { takeTokenFromUrl } from "./lib/api";
import { karma } from "./lib/store.svelte";

// A login link (`karmad token --url`) carries the token in the fragment.
const token = takeTokenFromUrl();
if (token) karma.login(token);

const target = document.getElementById("app");
if (!target) throw new Error("missing #app");
export default mount(App, { target });
