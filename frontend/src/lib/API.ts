interface MediaDir {
  Path: string;
  LastScanned: string;
}

interface MediaItem {
  ID: number;
  Path: string;
  LastPlayed: string;
}

interface MediaItemRes {
  res: MediaItem[];
  count: number;
}

interface FileExtension {
  ID: number;
  Extension: string;
}

interface SubTrack {
  id: number;
  title: string;
  selected: boolean;
  external: boolean;
  "external-filename"?: string;
}

interface Screenshot {
  name: string;
  url: string;
  modified_at: string;
}

interface Version {
  version: string;
  source_hash: string;
}

const API_BASE = "/gnuplex/api";
const headers = { "Content-Type": "application/json" };
const post = { method: "POST" };
const json = (res: Response) => res.json();
const emptyOk = async (res: Response) => {
  if (!res.ok) {
    throw new Error(await res.text());
  }
  return res;
};

class API {
  public static async play() {
    return await fetch(`${API_BASE}/play`, post);
  }

  public static async pause() {
    return await fetch(`${API_BASE}/pause`, post);
  }

  public static async playpause() {
    return await fetch(`${API_BASE}/playpause`, post);
  }

  public static async skip() {
    return await fetch(`${API_BASE}/skip`, post);
  }

  public static async getPos(): Promise<number> {
    return await fetch(`${API_BASE}/pos`).then(json);
  }

  public static async getTimeRemaining(): Promise<number> {
    return await fetch(`${API_BASE}/timeremaining`).then(json);
  }

  public static async getVersion(): Promise<Version> {
    return await fetch(`${API_BASE}/version`).then(json);
  }

  public static async setPos(pos: number) {
    return await fetch(`${API_BASE}/pos`, {
      ...post,
      headers,
      body: JSON.stringify({ pos }),
    }).then(emptyOk);
  }

  public static async getPaused(): Promise<boolean> {
    return await fetch(`${API_BASE}/paused`).then(json);
  }

  public static async getVol(): Promise<number> {
    return await fetch(`${API_BASE}/vol`).then(json);
  }

  public static async setVol(vol: number) {
    return await fetch(`${API_BASE}/vol`, {
      ...post,
      headers,
      body: JSON.stringify({ vol }),
    }).then(emptyOk);
  }

  public static async getNowPlaying(): Promise<MediaItem[] | null> {
    return await fetch(`${API_BASE}/nowplaying`).then(json);
  }

  public static async playMedia(mediaItem: MediaItem, play_next: boolean, play_last: boolean) {
    return await fetch(`${API_BASE}/playmedia`, {
      ...post,
      headers,
      body: JSON.stringify({ id: mediaItem.ID, play_next, play_last }),
    });
  }

  public static async cast(url: string, temp: boolean) {
    return await fetch(`${API_BASE}/cast`, {
      ...post,
      headers,
      body: JSON.stringify({ url, temp }),
    });
  }

  public static async getMediadirs(): Promise<MediaDir[]> {
    return await fetch(`${API_BASE}/mediadirs`).then(json);
  }

  public static async setMediadirs(mediadirs: string[]) {
    return await fetch(`${API_BASE}/mediadirs`, {
      ...post,
      headers,
      body: JSON.stringify(mediadirs),
    });
  }

  public static async getFileExts() {
    return await fetch(`${API_BASE}/file_exts`)
      .then(json)
      .then((data: FileExtension[]) => {
        return data.sort((a, b) =>
          a.Extension.toLowerCase() < b.Extension.toLowerCase() ? -1 : 1,
        );
      });
  }

  public static async setFileExts(file_exts: string[]) {
    return await fetch(`${API_BASE}/file_exts`, {
      ...post,
      headers,
      body: JSON.stringify(file_exts),
    });
  }

  public static async getMediaItems(
    search: string,
    paginationOffset: number,
  ): Promise<MediaItemRes> {
    const param = search || "";
    return await fetch(
      `${API_BASE}/mediaitems?search=${encodeURIComponent(param)}&offset=${encodeURIComponent(paginationOffset)}`,
    ).then(json);
  }

  public static async scanLib() {
    return await fetch(`${API_BASE}/scanlib`, post);
  }

  public static async getLast25Played(): Promise<MediaItem[]> {
    return await fetch(`${API_BASE}/last25`).then(json);
  }

  public static async getSubTracks(): Promise<SubTrack[] | null> {
    return await fetch(`${API_BASE}/sub`).then(json);
  }

  public static async setSubTrack(id: number) {
    const body = id === -1 ? { visible: false } : { visible: true, id };
    return await fetch(`${API_BASE}/sub`, {
      ...post,
      headers,
      body: JSON.stringify(body),
    });
  }

  public static async getSubDelay(): Promise<number> {
    return await fetch(`${API_BASE}/sub_delay`).then(json);
  }

  public static async setSubDelay(delay: number) {
    return await fetch(`${API_BASE}/sub_delay`, {
      ...post,
      headers,
      body: JSON.stringify({ delay }),
    });
  }

  public static async saveSubDelay() {
    return await fetch(`${API_BASE}/sub_save`, post);
  }

  public static async setFilter(filter: string) {
    return await fetch(`${API_BASE}/filter`, {
      ...post,
      headers,
      body: JSON.stringify({ filter }),
    });
  }

  public static async deleteQueueEntry(queue_index: number) {
    return await fetch(`${API_BASE}/queue_entry`, {
      method: "DELETE",
      headers,
      body: JSON.stringify(queue_index),
    });
  }

  public static async getRecentScreenshots(limit = 10): Promise<Screenshot[]> {
    return await fetch(`${API_BASE}/screenshots?limit=${encodeURIComponent(limit)}`).then(json);
  }

  public static async takeScreenshot(): Promise<Screenshot> {
    return await fetch(`${API_BASE}/screenshots`, post).then(json);
  }
}

export type { MediaDir, MediaItem, Screenshot, SubTrack };
export { API };
