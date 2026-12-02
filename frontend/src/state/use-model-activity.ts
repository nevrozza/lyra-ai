import {replaceEqualDeep} from '@tanstack/react-query';
import {useConnection} from './connections';
import type {Snapshot} from '../api/types';
import {projectActivity,type ModelActivity} from './model-activity';

// Cache by source identity, then share unchanged subtrees across SSE revisions.
// Never subscribe model cards to tool arguments or streamed reasoning.
let source:Snapshot|undefined;
let result:ModelActivity|undefined;
function select(state:ReturnType<typeof useConnection.getState>){
  const next=state.online?state.local:undefined;
  if(next!==source){source=next;result=next?replaceEqualDeep(result,projectActivity(next)):undefined;}
  return result;
}
export function useModelActivity(){return useConnection(select);}
