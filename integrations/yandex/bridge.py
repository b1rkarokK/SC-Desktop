"""Local stdio adapter for the unmodified yandex-music package.
Only the Rust process receives credentials and expiring media URLs.
"""
import json, logging, sys
from yandex_music import Client
logging.disable(logging.CRITICAL)

def track_dict(t):
    artists=t.artists or []
    album=(t.albums or [None])[0]
    cover=t.cover_uri
    published=getattr(album,'release_date',None)
    if published is not None: published=published.isoformat() if hasattr(published,'isoformat') else str(published)
    return {'published_at':published,'id':str(t.id),'title':t.title,'artist':', '.join(a.name for a in artists),
            'artist_id':str(artists[0].id) if artists else '0',
            'duration_ms':t.duration_ms or 0,'genre':getattr(album,'genre',None),
            'cover':('https://'+cover.replace('%%','400x400')) if cover else None,
            'permalink':'https://music.yandex.ru/album/'+str(album.id)+'/track/'+str(t.id) if album else 'https://music.yandex.ru/track/'+str(t.id),
            'available':bool(t.available or t.available_for_premium)}

def handle(req):
    op=req['op']; params=req.get('params') or {}; token=req.get('token')
    client=Client(token)
    if op=='auth_begin':
        c=client.request_device_code(device_name='SC Desk')
        return {'device_code':c.device_code,'code':c.user_code,'url':c.verification_url,'expires_in':c.expires_in,'interval':c.interval}
    if op=='auth_poll':
        token=client.poll_device_token(params['device_code'])
        return {'pending':token is None,'token':token.access_token if token else None}
    if not token: raise PermissionError('Login required')
    if op=='status':
        s=client.account_status(timeout=12)
        return {'connected':True,'has_plus':bool(s.plus and s.plus.has_plus)}
    if op=='search':
        offset=max(0,int(params.get('offset',0))); index=offset//20; output=[]; more=False
        for _ in range(5):
            s=client.search(params['query'],type_='track',page=index,timeout=12)
            page=s.tracks if s else None
            if not page or not page.results: break
            size=max(1,int(page.per_page)); base=index*size
            if not output and base>offset:
                index=offset//size
                continue
            skip=max(0,offset-base) if not output else 0
            selected=(page.results or [])[skip:skip+50-len(output)]
            output.extend(track_dict(t) for t in selected)
            more=base+skip+len(selected)<page.total
            if len(output)>=50 or not more: break
            index+=1
        return {'tracks':output,'more':more}
    if op=='offers':
        offers=[]
        for requested in params.get('ids',[])[:8]:
            info=client.tracks_file_info(str(requested),timeout=8)
            d=info.download_info if info else None
            if d and str(d.track_id).split(':')[0]==str(requested) and d.transport=='raw':
                offers.append({'id':str(requested),'codec':d.codec,'bitrate_kbps':d.bitrate})
        return {'offers':offers}
    if op=='resolve':
        requested=str(params['id']); tracks=client.tracks(requested,timeout=12)
        if not tracks: raise LookupError('Track missing')
        mode=params.get('mode','best')
        if mode not in ('stream','high','lossless','best'): raise ValueError('Unsupported quality mode')
        kwargs={'quality':'nq' if mode=='stream' else 'hq' if mode=='high' else 'lossless'}
        if mode in ('stream','high'): kwargs['codecs']=['mp3','aac-mp4','aac','he-aac-mp4','he-aac']
        info=client.tracks_file_info(requested,timeout=12,**kwargs)
        d=info.download_info if info else None
        if not d or str(d.track_id).split(':')[0]!=requested:
            raise LookupError('Returned recording does not match request')
        if d.transport!='raw': raise ValueError('Unsupported encrypted transport')
        return {'track':track_dict(tracks[0]),'url':d.url,'reported_codec':d.codec}
    raise ValueError('Unsupported operation')

if __name__=='__main__':
    try:
        line=sys.stdin.buffer.readline(1024*1024)
        request=json.loads(line)
        result={'ok':True,'result':handle(request)}
    except Exception as exc:
        # Never serialize raw exception messages: they may contain a signed URL.
        result={'ok':False,'error':type(exc).__name__}
    sys.stdout.write(json.dumps(result,ensure_ascii=True,separators=(',',':'))+'\n')
    sys.stdout.flush()
