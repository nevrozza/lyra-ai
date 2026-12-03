import test from 'node:test';
import assert from 'node:assert/strict';
import {readTreePreferences,toggleTreeItem} from '../src/state/disclosure-preferences.ts';
test('project disclosure is persisted and isolated by device',()=>{
 const first=toggleTreeItem({},'local',5);
 const next=toggleTreeItem(first,'device-a',5);
 assert.deepEqual(readTreePreferences(JSON.stringify(next),'number'),{local:[5],'device-a':[5]});
 assert.deepEqual(toggleTreeItem(next,'local',5),{'device-a':[5]});
});
test('group keys include project identity',()=>{
 const value=toggleTreeItem(toggleTreeItem({},'local','1/2'),'local','2/2');
 assert.deepEqual(readTreePreferences(JSON.stringify(value),'string'),{local:['1/2','2/2']});
 assert.deepEqual(toggleTreeItem(value,'local','1/2'),{local:['2/2']});
});
test('invalid persisted values are safely discarded',()=>{
 assert.deepEqual(readTreePreferences('broken','number'),{});
 assert.deepEqual(readTreePreferences('{"local":[1,1,"2",-1,null,3.5],"invalid":false,"__proto__":[4]}','number'),{local:[1]});
 assert.deepEqual(readTreePreferences('{"local":["2/3","bad",4]}','string'),{local:['2/3']});
});
