export interface OrderedQualityStatus { track_id:number; version?:number }

/** Replies and events can arrive in a different order than their snapshots. */
export function acceptsQualityStatus(current:OrderedQualityStatus|null,incoming:OrderedQualityStatus,id:number):boolean {
  if(incoming.track_id!==id)return false;
  return !current||current.track_id!==id||(incoming.version??0)>=(current.version??0);
}
