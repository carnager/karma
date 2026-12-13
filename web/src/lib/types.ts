// Names for the generated API types (`npm run gen:api` refreshes them).
import type { components } from "./api-schema";

type Schemas = components["schemas"];

export type Status = Schemas["Status"];
export type Connection = Schemas["Connection"];
export type Search = Schemas["Search"];
export type SearchResults = Schemas["SearchResults"];
export type SearchResult = Schemas["SearchResult"];
export type File = Schemas["File"];
export type Download = Schemas["Download"];
export type DownloadState = Schemas["DownloadState"];
export type Event = Schemas["Event"];
export type UserInfo = Schemas["UserInfo"];
export type Shares = Schemas["Shares"];
export type Folder = Schemas["Folder"];
export type Removed = Schemas["Removed"];
export type Settings = Schemas["Settings"];
export type SettingsUpdate = Schemas["SettingsUpdate"];
export type DirListing = Schemas["DirListing"];
export type ShareStatus = Schemas["ShareStatus"];
export type Message = Schemas["Message"];
export type Conversation = Schemas["Conversation"];
export type Wish = Schemas["Wish"];
export type WishUpdate = Schemas["WishUpdate"];
export type WishResult = Schemas["WishResult"];
export type WishResults = Schemas["WishResults"];
export type Timer = Schemas["Timer"];
export type ScheduledWish = Schemas["ScheduledWish"];
export type Timers = Schemas["Timers"];
export type User = Schemas["User"];
export type UserUpdate = Schemas["UserUpdate"];
export type Room = Schemas["Room"];
export type RoomInfo = Schemas["RoomInfo"];
export type RoomMessage = Schemas["RoomMessage"];
export type RoomDetails = Schemas["RoomDetails"];
export type Upload = Schemas["Upload"];
export type UploadState = Schemas["UploadState"];
